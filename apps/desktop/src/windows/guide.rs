//! The "Get started" window, opened at startup when no agent CLI is usable and from the menu: how
//! to install and sign in to each one, then the way to a first session.

use egui::{Align, Layout, Margin, RichText};
use xade_core::{ProviderError, ProviderId};

use crate::app::App;
use crate::chat::conversation;
use crate::settings::theme;
use crate::ui::controls;
use crate::ui::icons;
use crate::windows::header;
use crate::windows::session::ViewOut;

const CONTENT_WIDTH: f32 = 620.0;
/// Width of a step's name, so the commands line up.
const STEP_WIDTH: f32 = 64.0;

/// The window's geometry; what it shows is read from the preflights every frame.
#[derive(Default)]
pub struct GuideVm {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuideAction {
    CheckAgain,
    OpenFolder,
    /// The Local card's button: open the Local models screen.
    SetUpLocal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Checking,
    Ready,
    NotInstalled,
    NotSignedIn,
    Failed(String),
}

/// One CLI and where it stands.
pub struct Row {
    id: ProviderId,
    state: State,
}

struct Setup {
    name: &'static str,
    install: &'static str,
    sign_in: &'static str,
    docs: &'static str,
    /// A provider Xade Code sets up itself shows this button instead of terminal commands.
    button: Option<&'static str>,
}

/// Each vendor's own install and sign-in commands (macOS and Linux).
fn setup(id: ProviderId) -> Setup {
    match id {
        ProviderId::Claude => Setup {
            name: "Claude Code",
            install: "curl -fsSL https://claude.ai/install.sh | bash",
            sign_in: "claude auth login",
            docs: "https://code.claude.com/docs/en/setup",
            button: None,
        },
        ProviderId::Codex => Setup {
            name: "Codex",
            install: "curl -fsSL https://chatgpt.com/codex/install.sh | sh",
            sign_in: "codex login",
            docs: "https://developers.openai.com/codex",
            button: None,
        },
        ProviderId::Antigravity => Setup {
            name: "Antigravity",
            install: "curl -fsSL https://antigravity.google/cli/install.sh | bash",
            sign_in: "agy",
            docs: "https://antigravity.google/docs/install?tab=cli",
            button: None,
        },
        ProviderId::OpenCode => Setup {
            name: "OpenCode",
            install: "curl -fsSL https://opencode.ai/v2/install | bash",
            sign_in: "opencode auth login",
            docs: "https://opencode.ai/docs",
            button: None,
        },
        ProviderId::Grok => Setup {
            name: "Grok",
            install: "curl -fsSL https://x.ai/cli/unified/install.sh | bash",
            sign_in: "grok login",
            docs: "https://docs.grok.com/build",
            button: None,
        },
        ProviderId::Copilot => Setup {
            name: "Copilot",
            install: "curl -fsSL https://gh.io/copilot-install | bash",
            sign_in: "copilot login",
            docs: "https://docs.github.com/copilot/how-tos/copilot-cli",
            button: None,
        },
        // No vendor CLI to install or sign in to: Xade Code sets it up from its own screen.
        ProviderId::Local => Setup {
            name: "Local AI",
            install: "",
            sign_in: "",
            docs: "https://github.com/juliomatcom/xade-code/blob/main/docs/local.md",
            button: Some(crate::i18n::t().windows.guide_setup_local),
        },
    }
}

/// Every registered provider, in the app's order.
pub fn rows(app: &App) -> Vec<Row> {
    app.providers
        .iter()
        .map(|p| {
            let id = p.id();
            let state = if app.home.pending.contains(&id) {
                State::Checking
            } else {
                match app.home.preflight.get(&id) {
                    None | Some(Ok(())) => State::Ready,
                    Some(Err(ProviderError::NotInstalled)) => State::NotInstalled,
                    Some(Err(ProviderError::NotLoggedIn)) => State::NotSignedIn,
                    Some(Err(e)) => State::Failed(e.to_string()),
                }
            };
            Row { id, state }
        })
        .collect()
}

pub fn show(ui: &mut egui::Ui, _vm: &GuideVm, rows: &[Row]) -> ViewOut {
    let t = &crate::i18n::t().windows;
    let mut out = ViewOut::default();
    header::header(ui, &|ui| controls::header_badge(ui, t.guide_badge), |ui| {
        ui.add(egui::Label::new(RichText::new(t.guide_title).strong()).truncate());
    });
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(Margin::same(16))
                .show(ui, |ui| {
                    let width = ui.available_width().min(CONTENT_WIDTH);
                    let indent = (ui.available_width() - width) / 2.0;
                    ui.horizontal(|ui| {
                        ui.add_space(indent);
                        ui.vertical(|ui| {
                            ui.set_width(width);
                            out.guide = body(ui, rows);
                        });
                    });
                });
        });
    out
}

fn body(ui: &mut egui::Ui, rows: &[Row]) -> Option<GuideAction> {
    let t = &crate::i18n::t().windows;
    let mut action = None;
    let ready: Vec<_> = rows
        .iter()
        .filter(|r| r.state == State::Ready)
        .map(|r| setup(r.id).name)
        .collect();
    ui.label(theme::title(t.guide_welcome, 20.0));
    ui.label(t.guide_intro);
    ui.add_space(12.0);
    for row in rows {
        if let Some(clicked) = card(ui, row) {
            action = Some(clicked);
        }
        ui.add_space(8.0);
    }
    ui.add_space(4.0);
    if !ready.is_empty() {
        ready_label(ui, &ready);
    }
    ui.horizontal(|ui| {
        if !ready.is_empty() && open_folder_button(ui) {
            action = Some(GuideAction::OpenFolder);
        }
        if ready.len() < rows.len() {
            let idle = rows.iter().all(|r| r.state != State::Checking);
            let button = egui::Button::new(icons::with(icons::RETRY, t.guide_check_again));
            if ui.add_enabled(idle, button).clicked() {
                action = Some(GuideAction::CheckAgain);
            }
        }
    });
    // Local is set up in Xade Code, not found on a PATH.
    if rows
        .iter()
        .any(|r| r.state == State::NotInstalled && r.id != ProviderId::Local)
    {
        ui.add_space(8.0);
        ui.label(
            RichText::new(t.guide_path_hint)
                .small()
                .color(theme::text_muted()),
        );
    }
    action
}

fn ready_label(ui: &mut egui::Ui, names: &[&str]) {
    let text = (crate::i18n::t().windows.guide_ready)(&names.join(", "));
    ui.label(RichText::new(icons::with(icons::APPROVE, &text)).color(theme::ok()));
}

fn open_folder_button(ui: &mut egui::Ui) -> bool {
    let label = crate::i18n::t().windows.guide_open_folder;
    ui.button(icons::with(icons::ADD_DIR, label)).clicked()
}

/// The guide's last step on its own, for a page shown in its place: which of `ready` can start,
/// and the button that opens a folder. True when it was clicked.
pub fn open_folder_step(ui: &mut egui::Ui, ready: &[ProviderId]) -> bool {
    let names: Vec<_> = ready.iter().map(|id| setup(*id).name).collect();
    ready_label(ui, &names);
    open_folder_button(ui)
}

fn card(ui: &mut egui::Ui, row: &Row) -> Option<GuideAction> {
    let t = &crate::i18n::t().windows;
    let setup = setup(row.id);
    let mut action = None;
    let (status, color) = match &row.state {
        State::Checking => (t.guide_checking, theme::text_muted()),
        State::Ready => (t.guide_ready_state, theme::ok()),
        State::NotInstalled if setup.button.is_some() => (t.guide_not_set_up, theme::text_muted()),
        State::NotInstalled => (t.guide_not_installed, theme::text_muted()),
        State::NotSignedIn => (t.guide_not_signed_in, theme::warn()),
        State::Failed(_) => (t.guide_not_working, theme::danger()),
    };
    egui::Frame::new()
        .fill(theme::glass(theme::bg_raised()))
        .stroke(egui::Stroke::new(1.0, theme::border()))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                if let Some(tex) = conversation::cli_symbol(ui.ctx(), row.id) {
                    ui.add(egui::Image::new(&tex).fit_to_exact_size(egui::vec2(16.0, 16.0)));
                }
                ui.label(RichText::new(setup.name).strong());
                ui.label(RichText::new(status).small().color(color));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.hyperlink_to(RichText::new(t.guide_docs).small(), setup.docs);
                });
            });
            match (&row.state, setup.button) {
                (State::Checking | State::Ready, _) => {}
                (State::NotInstalled | State::NotSignedIn, Some(label)) => {
                    ui.add_space(4.0);
                    if ui.button(label).clicked() {
                        action = Some(GuideAction::SetUpLocal);
                    }
                }
                (State::NotInstalled, None) => {
                    command(ui, t.guide_step_install, setup.install);
                    command(ui, t.guide_step_sign_in, setup.sign_in);
                }
                (State::NotSignedIn, None) => command(ui, t.guide_step_sign_in, setup.sign_in),
                (State::Failed(error), _) => {
                    ui.label(RichText::new(error).small().color(theme::danger()));
                }
            }
        });
    action
}

/// A step's terminal command with its Copy button.
fn command(ui: &mut egui::Ui, step: &str, text: &str) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(STEP_WIDTH, ui.spacing().interact_size.y),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_min_width(STEP_WIDTH);
                ui.label(RichText::new(step).small().color(theme::text_muted()));
            },
        );
        egui::Frame::new()
            .fill(theme::glass(theme::bg_terminal()))
            .inner_margin(Margin::symmetric(8, 4))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(crate::ui::controls::pill_button(icons::COPY))
                            .on_hover_text(crate::i18n::t().windows.guide_copy)
                            .clicked()
                        {
                            ui.ctx().copy_text(text.to_owned());
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.add(egui::Label::new(RichText::new(text).monospace()).wrap());
                        });
                    });
                });
            });
    });
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    /// Every text a headless frame of the guide paints.
    fn painted(rows: &[Row]) -> Vec<String> {
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 900.0),
            )),
            ..Default::default()
        };
        let vm = GuideVm::default();
        let draw = |ui: &mut egui::Ui| {
            show(ui, &vm, rows);
        };
        ctx.run_ui(input(), draw).textures_delta.clear();
        let mut out = ctx.run_ui(input(), draw);
        out.textures_delta.clear();
        fn walk(s: &egui::Shape, t: &mut Vec<String>) {
            match s {
                egui::Shape::Text(x) => t.push(x.galley.text().to_string()),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, t)),
                _ => {}
            }
        }
        let mut texts = Vec::new();
        out.shapes.iter().for_each(|c| walk(&c.shape, &mut texts));
        texts
    }

    fn row(id: ProviderId, state: State) -> Row {
        Row { id, state }
    }

    #[test]
    fn opencode_shows_its_own_install_and_sign_in_commands() {
        let texts = painted(&[row(ProviderId::OpenCode, State::NotInstalled)]);
        for want in [
            "OpenCode",
            "curl -fsSL https://opencode.ai/v2/install | bash",
            "opencode auth login",
        ] {
            assert!(texts.iter().any(|t| t == want), "{want}: {texts:?}");
        }
    }

    #[test]
    fn grok_shows_its_own_install_and_sign_in_commands() {
        let texts = painted(&[row(ProviderId::Grok, State::NotInstalled)]);
        for want in [
            "Grok",
            "curl -fsSL https://x.ai/cli/unified/install.sh | bash",
            "grok login",
        ] {
            assert!(texts.iter().any(|t| t == want), "{want}: {texts:?}");
        }
    }

    #[test]
    fn copilot_shows_its_own_install_and_sign_in_commands() {
        let texts = painted(&[row(ProviderId::Copilot, State::NotInstalled)]);
        for want in [
            "Copilot",
            "curl -fsSL https://gh.io/copilot-install | bash",
            "copilot login",
        ] {
            assert!(texts.iter().any(|t| t == want), "{want}: {texts:?}");
        }
    }

    #[test]
    fn local_offers_a_setup_button_not_terminal_commands() {
        let texts = painted(&[row(ProviderId::Local, State::NotInstalled)]);
        assert!(texts.iter().any(|t| t == "Local AI"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Not set up"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Set up Local AI"), "{texts:?}");
        assert!(
            !texts.iter().any(|t| t == "Install" || t == "Sign in"),
            "{texts:?}"
        );
        assert!(!texts.iter().any(|t| t.contains("not found?")), "{texts:?}");
        let ready = painted(&[row(ProviderId::Local, State::Ready)]);
        assert!(!ready.iter().any(|t| t == "Set up Local AI"), "{ready:?}");
    }

    #[test]
    fn each_state_shows_only_the_steps_it_still_needs() {
        let claude = setup(ProviderId::Claude);
        let missing = painted(&[row(ProviderId::Claude, State::NotInstalled)]);
        assert!(missing.iter().any(|t| t == claude.install), "{missing:?}");
        assert!(missing.iter().any(|t| t == claude.sign_in));
        assert!(missing.iter().any(|t| t.ends_with("Check again")));

        let signed_out = painted(&[row(ProviderId::Claude, State::NotSignedIn)]);
        assert!(!signed_out.iter().any(|t| t == claude.install));
        assert!(signed_out.iter().any(|t| t == claude.sign_in));
        assert!(!signed_out.iter().any(|t| t.contains("not found?")));

        let ready = painted(&[
            row(ProviderId::Claude, State::Ready),
            row(ProviderId::Codex, State::NotInstalled),
        ]);
        assert!(ready.iter().any(|t| t.ends_with("Open a folder")));
        assert!(ready.iter().any(|t| t.ends_with("Check again")));
        assert!(!ready.iter().any(|t| t == claude.sign_in));

        let all_ready = painted(&[row(ProviderId::Claude, State::Ready)]);
        assert!(!all_ready.iter().any(|t| t.ends_with("Check again")));
    }
}
