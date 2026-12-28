//! Help dialog: answers to the questions the UI does not answer by itself, in two columns, each
//! with the button that does what it describes.

use std::path::PathBuf;

use egui::RichText;

use crate::app::App;
use crate::logging;
use crate::settings::keymap::{self, Action};
use crate::settings::theme;
use crate::ui::icons;

const ISSUES_URL: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/issues/new");
/// Width of one column; the dialog is two of them plus the gap.
const COLUMN_WIDTH: f32 = 340.0;
const COLUMN_GAP: f32 = 20.0;

/// What a button in the dialog asks for; applied once the dialog has drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HelpAction {
    ReportBug,
    OpenLogs,
    OpenDataFolder,
    OpenSettings,
    RestoreSettings,
    Shortcuts,
}

impl HelpAction {
    fn label(self) -> String {
        let t = &crate::i18n::t().app;
        match self {
            Self::ReportBug => icons::with(icons::BUG, t.help_report_bug),
            Self::OpenLogs => icons::with(icons::FOLDER_OPEN, t.help_open_logs),
            Self::OpenDataFolder => icons::with(icons::FOLDER_OPEN, t.help_open_data),
            Self::OpenSettings => icons::with(icons::SETTINGS, t.help_open_settings),
            Self::RestoreSettings => icons::with(icons::RETRY, t.help_restore_defaults),
            Self::Shortcuts => icons::with(icons::SHORTCUTS, t.help_show_shortcuts),
        }
    }
}

struct Entry {
    question: &'static str,
    answer: String,
    actions: &'static [HelpAction],
}

/// `text` followed by ` (<shortcut>)` when `action` has one.
fn with_key(text: &str, action: Action) -> String {
    let key = keymap::shortcut_text(action);
    if key.is_empty() {
        text.to_string()
    } else {
        format!("{text} ({key})")
    }
}

/// The entries, left column first; `data` is the data folder, shown where it helps.
fn entries(data: &str, send_on_enter: bool) -> (Vec<Entry>, Vec<Entry>) {
    let t = &crate::i18n::t().app;
    let left = vec![
        Entry {
            question: t.help_q_report,
            answer: t.help_a_report.into(),
            actions: &[HelpAction::ReportBug, HelpAction::OpenLogs],
        },
        Entry {
            question: t.help_q_logs,
            answer: (t.help_a_logs)(data),
            actions: &[HelpAction::OpenLogs],
        },
        Entry {
            question: t.help_q_data,
            answer: (t.help_a_data)(data),
            actions: &[HelpAction::OpenDataFolder],
        },
        Entry {
            question: t.help_q_delete,
            answer: t.help_a_delete.into(),
            actions: &[],
        },
        Entry {
            question: t.help_q_remove_folder,
            answer: t.help_a_remove_folder.into(),
            actions: &[],
        },
        Entry {
            question: t.help_q_reset,
            answer: (t.help_a_reset)(&with_key(t.help_open_settings, Action::OpenSettings)),
            actions: &[HelpAction::OpenSettings, HelpAction::RestoreSettings],
        },
    ];
    let right = vec![
        Entry {
            question: t.help_q_cache,
            answer: t.help_a_cache.into(),
            actions: &[],
        },
        Entry {
            question: t.help_q_yellow_dot,
            answer: t.help_a_yellow_dot.into(),
            actions: &[],
        },
        Entry {
            question: t.help_q_terminal,
            answer: t.help_a_terminal.into(),
            actions: &[],
        },
        Entry {
            question: t.help_q_send_while,
            answer: (t.help_a_send_while)(
                &keymap::send_hint_key(send_on_enter),
                &keymap::send_other_hint_key(send_on_enter),
            ),
            actions: &[],
        },
        Entry {
            question: t.help_q_auto,
            answer: (t.help_a_auto)(&with_key(t.help_auto_button, Action::ToggleAuto)),
            actions: &[],
        },
        Entry {
            question: t.help_q_computer,
            answer: (t.help_a_computer)(crate::agents::computer::stop_chord()),
            actions: &[],
        },
        Entry {
            question: t.help_q_shortcuts,
            answer: t.help_a_shortcuts.into(),
            actions: &[HelpAction::Shortcuts],
        },
    ];
    (left, right)
}

/// One question with its answer and buttons; returns the button clicked.
fn entry(ui: &mut egui::Ui, e: &Entry) -> Option<HelpAction> {
    let mut clicked = None;
    ui.label(RichText::new(e.question).strong());
    ui.add_space(2.0);
    ui.label(RichText::new(&e.answer).color(theme::text_muted()));
    if !e.actions.is_empty() {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            for a in e.actions {
                if ui
                    .add(crate::ui::controls::pill_button(a.label()))
                    .clicked()
                {
                    clicked = Some(*a);
                }
            }
        });
    }
    ui.add_space(14.0);
    clicked
}

/// The data folder: the parent of the logs folder.
fn data_dir(app: &App) -> Option<PathBuf> {
    app.log_dir.as_deref()?.parent().map(PathBuf::from)
}

/// Draws the dialog while `app.help_open`; Close, Esc or a click outside closes it.
pub fn show(app: &mut App, ctx: &egui::Context) {
    if !app.help_open {
        return;
    }
    let t = &crate::i18n::t().app;
    let data = data_dir(app).map_or_else(
        || t.help_data_folder.to_string(),
        |d| crate::app::errors::redact(&d.display().to_string(), dirs::home_dir().as_deref()),
    );
    let (left, right) = entries(&data, app.config.send_on_enter);
    let mut close = false;
    let mut action = None;
    let resp = crate::ui::modal(ctx, egui::Id::unique("help")).show(ctx, |ui| {
        let width = COLUMN_WIDTH * 2.0 + COLUMN_GAP;
        ui.set_width(width);
        close = crate::ui::modal_header(
            ui,
            theme::title(icons::with(icons::HELP, t.help_title), 20.0),
        );
        ui.add_space(10.0);
        let max_height = (ctx.content_rect().height() - 160.0).max(200.0);
        egui::ScrollArea::vertical()
            .max_height(max_height)
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    for (i, column) in [&left, &right].into_iter().enumerate() {
                        if i > 0 {
                            ui.add_space(COLUMN_GAP);
                        }
                        ui.vertical(|ui| {
                            ui.set_width(COLUMN_WIDTH);
                            for e in column {
                                if let Some(a) = entry(ui, e) {
                                    action = Some(a);
                                }
                            }
                        });
                    }
                });
            });
    });
    if let Some(a) = action {
        apply(app, ctx, a);
    }
    if close || resp.should_close() {
        app.help_open = false;
    }
}

fn apply(app: &mut App, ctx: &egui::Context, action: HelpAction) {
    match action {
        HelpAction::ReportBug => ctx.open_url(egui::OpenUrl::new_tab(ISSUES_URL)),
        HelpAction::OpenLogs => {
            if let Some(dir) = &app.log_dir {
                logging::open_dir(dir);
            }
        }
        HelpAction::OpenDataFolder => {
            if let Some(dir) = data_dir(app) {
                logging::open_dir(&dir);
            }
        }
        HelpAction::OpenSettings => {
            app.help_open = false;
            app.open_settings();
        }
        HelpAction::RestoreSettings => app.restore_default_settings(),
        HelpAction::Shortcuts => {
            app.help_open = false;
            app.keymaps_open = true;
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn the_issue_link_points_at_the_repository() {
        assert!(ISSUES_URL.starts_with("https://github.com/"));
        assert!(ISSUES_URL.ends_with("/issues/new"));
    }

    #[test]
    fn answers_name_the_data_folder_and_both_columns_are_filled() {
        let (left, right) = entries("~/.local/share/xade", true);
        assert!(!left.is_empty() && !right.is_empty());
        let logs = left.iter().find(|e| e.question.contains("logs")).unwrap();
        assert!(logs.answer.contains("~/.local/share/xade/logs"));
    }

    #[test]
    fn draws_two_columns_and_closes_on_escape() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let dir = std::env::temp_dir().join(format!("xade-help-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        crate::settings::theme::apply(&ctx);
        let mut app = App::for_test(&ctx, rt.handle().clone(), &dir.join("workspace.db"));
        app.help_open = true;
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                events,
                ..Default::default()
            };
            ctx.run_pass(input, |ctx| show(app, ctx))
                .drop_without_applying_deltas();
        };
        frame(&mut app, vec![]);
        frame(&mut app, vec![]);
        assert!(app.help_open);
        let esc = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut app, vec![esc]);
        frame(&mut app, vec![]);
        assert!(!app.help_open);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
