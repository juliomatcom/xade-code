//! Error rows of a transcript.

use super::*;

pub(super) const ERROR_SUMMARY_CHARS: usize = 160;

pub(super) const ERROR_DETAILS_MAX_HEIGHT: f32 = 160.0;

/// Single-line summary of an error message, suitable for chat lines and hover tooltips.
pub(crate) fn error_summary(msg: &str) -> Cow<'_, str> {
    split_error(msg).0
}

/// Splits an error into its single-line summary and any remaining detail (from extra lines, or the
/// full message when a single line exceeds `ERROR_SUMMARY_CHARS`).
pub(super) fn split_error(msg: &str) -> (Cow<'_, str>, Option<&str>) {
    let trimmed = msg.trim();
    if let Some((first, rest)) = trimmed.split_once('\n') {
        let first = first.trim_end();
        let rest = rest.trim();
        let details = (!rest.is_empty()).then_some(rest);
        if first.chars().count() > ERROR_SUMMARY_CHARS {
            let cut: String = first.chars().take(ERROR_SUMMARY_CHARS).collect();
            return (Cow::Owned(format!("{cut}…")), Some(trimmed));
        }
        return (Cow::Borrowed(first), details);
    }
    if trimmed.chars().count() > ERROR_SUMMARY_CHARS {
        let cut: String = trimmed.chars().take(ERROR_SUMMARY_CHARS).collect();
        return (Cow::Owned(format!("{cut}…")), Some(trimmed));
    }
    (Cow::Borrowed(trimmed), None)
}

/// Renders a session error at the bottom of the transcript: always one concise line, with any
/// multi-line or long detail collapsed under an inline `Details` toggle.
pub(super) fn error_block(ui: &mut egui::Ui, session_id: SessionId, msg: &str) {
    let (summary, details) = split_error(msg);
    ui.label(RichText::new(summary.as_ref()).color(theme::danger()));
    let Some(details) = details else {
        return;
    };
    let id = egui::Id::unique(("session_error_details", session_id));
    let state =
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false);
    state
        .show_header(ui, |ui| {
            ui.label(
                RichText::new(crate::i18n::t().chat.error_details)
                    .small()
                    .color(theme::text_muted()),
            );
        })
        .body(|ui| {
            egui::Frame::new()
                .fill(theme::glass(theme::bg_terminal()))
                .stroke(egui::Stroke::new(1.0, theme::border()))
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::ScrollArea::vertical()
                        .id_salt((id, "scroll"))
                        .max_height(ERROR_DETAILS_MAX_HEIGHT)
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(details)
                                    .small()
                                    .monospace()
                                    .color(theme::text_muted()),
                            );
                        });
                });
        });
}
