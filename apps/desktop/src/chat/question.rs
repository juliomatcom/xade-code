//! A question the model asks through its tool (`xade_core::question`), above the composer: a step
//! per question with its options, a line to type another answer, and what goes back.

use egui::RichText;
use xade_core::question::{self, Question};

use crate::settings::theme;
use crate::ui::{controls, icons};

/// Room inside an option's row.
const ROW_PAD: egui::Margin = egui::Margin::symmetric(12, 8);
/// Room inside the line for an answer of one's own: its text starts where an option's does, and
/// it is taller than its one line of text needs, so it reads as a place to write.
const ANSWER_PAD: egui::Margin = egui::Margin::symmetric(12, 12);

/// What has been picked and typed so far.
pub struct QuestionState {
    questions: Vec<Question>,
    /// The question shown.
    step: usize,
    /// Per question, per option.
    picked: Vec<Vec<bool>>,
    /// Per question: an answer of the user's own, instead of an option or beside several.
    typed: Vec<String>,
}

/// What the user decided.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Every question with its answer.
    Answer(Vec<(String, String)>),
    /// No answer to any of them.
    Skip,
}

impl QuestionState {
    /// `None` when the tool input has no question to show.
    pub fn new(input_json: &str) -> Option<Self> {
        let questions = question::parse(input_json)?;
        Some(QuestionState {
            step: 0,
            picked: questions
                .iter()
                .map(|q| vec![false; q.options.len()])
                .collect(),
            typed: vec![String::new(); questions.len()],
            questions,
        })
    }

    fn answer(&self, i: usize) -> Option<String> {
        let labels: Vec<&str> = self.questions[i]
            .options
            .iter()
            .zip(&self.picked[i])
            .filter(|(_, picked)| **picked)
            .map(|(option, _)| option.label.as_str())
            .collect();
        question::answer(&labels, &self.typed[i])
    }

    /// Every answer, once none is missing.
    fn answers(&self) -> Option<Vec<(String, String)>> {
        (0..self.questions.len())
            .map(|i| Some((self.questions[i].question.clone(), self.answer(i)?)))
            .collect()
    }

    fn is_last(&self) -> bool {
        self.step + 1 == self.questions.len()
    }

    /// Picks option `o` of the question shown; true when that answers everything there is.
    fn pick(&mut self, o: usize) -> bool {
        let step = self.step;
        if self.questions[step].multi_select {
            self.picked[step][o] = !self.picked[step][o];
            return false;
        }
        // One answer: an option or the user's own words.
        self.picked[step].fill(false);
        self.picked[step][o] = true;
        self.typed[step].clear();
        if self.questions.len() == 1 {
            return true;
        }
        if !self.is_last() {
            self.step += 1;
        }
        false
    }

    /// Next or Submit: moves on, or to the first question still unanswered.
    fn confirm(&mut self) -> Option<Outcome> {
        if !self.is_last() {
            self.step += 1;
            return None;
        }
        match self.answers() {
            Some(answers) => Some(Outcome::Answer(answers)),
            None => {
                if let Some(open) = (0..self.questions.len()).find(|i| self.answer(*i).is_none()) {
                    self.step = open;
                }
                None
            }
        }
    }
}

/// Draws the question shown and its controls; what the user decided, once they have.
pub fn show(ui: &mut egui::Ui, state: &mut QuestionState) -> Option<Outcome> {
    let t = &crate::i18n::t().windows;
    let mut outcome = None;
    egui::Frame::new()
        .fill(theme::glass(theme::bg_raised()))
        .stroke(egui::Stroke::new(1.0, theme::accent()))
        .corner_radius(theme::CARD_RADIUS)
        .inner_margin(12)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let step = state.step;
            let total = state.questions.len();
            ui.horizontal(|ui| {
                let header = &state.questions[step].header;
                if !header.is_empty() {
                    controls::badge(ui, header, theme::accent());
                }
                if total > 1 {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if step_button(ui, icons::NEXT, step + 1 < total, t.question_next_tip) {
                            state.step += 1;
                        }
                        if step_button(ui, icons::PREV, step > 0, t.question_previous_tip) {
                            state.step -= 1;
                        }
                        ui.label(
                            RichText::new((t.question_step)(step + 1, total))
                                .color(theme::text_muted()),
                        );
                    });
                }
            });
            let size = egui::TextStyle::Body.resolve(ui.style()).size;
            let text = theme::title(state.questions[step].question.as_str(), size);
            ui.add(egui::Label::new(text).wrap());
            ui.add_space(4.0);

            let several = state.questions[step].multi_select;
            let mut clicked = None;
            for (o, option) in state.questions[step].options.iter().enumerate() {
                if option_row(ui, o, option, state.picked[step][o], several) {
                    clicked = Some(o);
                }
            }
            if let Some(o) = clicked {
                if state.pick(o) {
                    outcome = state.answers().map(Outcome::Answer);
                }
            }

            let typed = ui.add(
                egui::TextEdit::singleline(&mut state.typed[step])
                    .hint_text(t.question_type_answer)
                    .margin(ANSWER_PAD)
                    .desired_width(f32::INFINITY),
            );
            if typed.changed() && !several && !state.typed[step].trim().is_empty() {
                state.picked[step].fill(false);
            }
            let entered = typed.lost_focus()
                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                && state.answer(step).is_some();

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (label, ready) = if state.is_last() {
                        (t.question_submit, state.answers().is_some())
                    } else {
                        (t.question_next, state.answer(step).is_some())
                    };
                    let go = ui.add_enabled(ready, controls::primary_button(label));
                    if go.clicked() || (entered && ready) {
                        outcome = state.confirm();
                    }
                    if ui.button(t.question_skip).clicked() {
                        outcome = Some(Outcome::Skip);
                    }
                });
            });
        });
    ui.add_space(8.0);
    outcome
}

/// An arrow to the question before or after, named `name`. True when clicked.
fn step_button(ui: &mut egui::Ui, icon: &str, enabled: bool, name: &str) -> bool {
    let resp = ui.add_enabled(enabled, egui::Button::new(icon));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    resp.on_hover_text(name).clicked()
}

/// One option: its number, label and description, the whole row to click. True when clicked.
fn option_row(
    ui: &mut egui::Ui,
    index: usize,
    option: &question::Choice,
    picked: bool,
    several: bool,
) -> bool {
    // Painted once the row's size and hover are known.
    let background = ui.painter().add(egui::Shape::Noop);
    let quiet = |text: RichText| egui::Label::new(text).selectable(false);
    let row = egui::Frame::new()
        .inner_margin(ROW_PAD)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.add(quiet(
                    RichText::new((index + 1).to_string()).color(theme::text_muted()),
                ));
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.add(quiet(RichText::new(&option.label).strong()));
                        if picked {
                            ui.add(quiet(RichText::new(icons::APPROVE).color(theme::accent())));
                        }
                    });
                    if !option.description.is_empty() {
                        let text = RichText::new(&option.description).color(theme::text_muted());
                        ui.add(quiet(text).wrap());
                    }
                });
            });
        })
        .response;
    let id = ui.scope_id().with(("question_option", index));
    let resp = ui.interact(row.rect, id, egui::Sense::click());
    let kind = if several {
        egui::Role::CheckBox
    } else {
        egui::Role::RadioButton
    };
    resp.widget_info(|| egui::WidgetInfo::selected(kind, true, picked, &option.label));
    let fill = if resp.hovered() {
        theme::bg_hover()
    } else {
        theme::bg_panel()
    };
    let stroke = if picked {
        theme::accent()
    } else {
        theme::border()
    };
    ui.painter().set(
        background,
        egui::epaint::RectShape::new(
            row.rect,
            egui::CornerRadius::same(theme::BUTTON_RADIUS),
            fill,
            egui::Stroke::new(1.0, stroke),
            egui::StrokeKind::Inside,
        ),
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    use egui_kittest::Harness;

    use super::*;

    const ONE: &str = r#"{"questions":[{"question":"Which color?","header":"Color","multiSelect":false,
        "options":[{"label":"Red","description":"Warm."},{"label":"Blue","description":"Cool."}]}]}"#;
    const TWO: &str = r#"{"questions":[
        {"question":"Which color?","header":"Color","multiSelect":false,
         "options":[{"label":"Red","description":"Warm."},{"label":"Blue","description":"Cool."}]},
        {"question":"Which sizes?","header":"Sizes","multiSelect":true,
         "options":[{"label":"Small"},{"label":"Medium"},{"label":"Large"}]}]}"#;

    struct Wizard {
        state: QuestionState,
        outcome: Option<Outcome>,
    }

    fn wizard(input: &str) -> Harness<'static, Wizard> {
        let mut harness = Harness::builder()
            .with_size([700.0, 500.0])
            .with_context_setup(crate::settings::theme::apply)
            .build_ui_state(
                |ui, wizard: &mut Wizard| {
                    if let Some(outcome) = show(ui, &mut wizard.state) {
                        wizard.outcome = Some(outcome);
                    }
                },
                Wizard {
                    state: QuestionState::new(input).unwrap(),
                    outcome: None,
                },
            );
        harness.run();
        harness
    }

    fn click(harness: &mut Harness<'static, Wizard>, role: Role, label: &str) {
        harness.get_by_role_and_label(role, label).click();
        harness.run();
    }

    fn pairs(answers: &[(&str, &str)]) -> Option<Outcome> {
        Some(Outcome::Answer(
            answers
                .iter()
                .map(|(q, a)| (q.to_string(), a.to_string()))
                .collect(),
        ))
    }

    #[test]
    fn one_question_is_answered_by_clicking_an_option() {
        let t = &crate::i18n::t().windows;
        let mut harness = wizard(ONE);
        assert!(harness.query_by_label("Which color?").is_some());
        assert!(harness.query_by_label("Cool.").is_some());
        assert!(
            harness.query_by_label(t.question_previous_tip).is_none(),
            "one question has no steps to move between"
        );
        click(&mut harness, Role::RadioButton, "Blue");
        assert_eq!(harness.state().outcome, pairs(&[("Which color?", "Blue")]));
    }

    #[test]
    fn several_questions_are_stepped_through_and_sent_together() {
        let t = &crate::i18n::t().windows;
        let mut harness = wizard(TWO);
        assert!(harness
            .query_by_label((t.question_step)(1, 2).as_str())
            .is_some());
        click(&mut harness, Role::RadioButton, "Red");
        assert_eq!(harness.state().outcome, None, "the next question first");
        assert!(harness.query_by_label("Which sizes?").is_some());

        // Nothing picked yet: Submit waits.
        click(&mut harness, Role::Button, t.question_submit);
        assert_eq!(harness.state().outcome, None);
        click(&mut harness, Role::CheckBox, "Small");
        click(&mut harness, Role::CheckBox, "Large");
        click(&mut harness, Role::CheckBox, "Medium");
        click(&mut harness, Role::CheckBox, "Medium");
        click(&mut harness, Role::Button, t.question_submit);
        assert_eq!(
            harness.state().outcome,
            pairs(&[("Which color?", "Red"), ("Which sizes?", "Small, Large")])
        );
    }

    #[test]
    fn a_typed_answer_replaces_the_option_of_a_single_choice() {
        let t = &crate::i18n::t().windows;
        let mut harness = wizard(TWO);
        click(&mut harness, Role::RadioButton, "Red");
        click(&mut harness, Role::CheckBox, "Small");
        // Back to the first question, to answer it in words instead.
        harness.get_by_label(t.question_previous_tip).click();
        harness.run();
        let input = harness.get_by_role(Role::TextInput);
        input.focus();
        input.type_text("teal");
        harness.run();
        harness.get_by_label(t.question_next_tip).click();
        harness.run();
        click(&mut harness, Role::Button, t.question_submit);
        assert_eq!(
            harness.state().outcome,
            pairs(&[("Which color?", "teal"), ("Which sizes?", "Small")])
        );
    }

    #[test]
    fn skip_answers_nothing() {
        let t = &crate::i18n::t().windows;
        let mut harness = wizard(TWO);
        click(&mut harness, Role::Button, t.question_skip);
        assert_eq!(harness.state().outcome, Some(Outcome::Skip));
    }

    struct LayoutProbe {
        state: QuestionState,
        bottom: Option<egui::Rect>,
        central: Option<egui::Rect>,
    }

    #[test]
    fn bottom_panel_stays_compact_and_above_the_conversation() {
        let mut harness = Harness::builder()
            .with_size([700.0, 800.0])
            .with_context_setup(crate::settings::theme::apply)
            .build_ui_state(
                |ui, probe: &mut LayoutProbe| {
                    let bottom = egui::Panel::bottom("composer")
                        .resizable(false)
                        .show_separator_line(false)
                        .frame(egui::Frame::new().inner_margin(egui::Margin::same(8)))
                        .show(ui, |ui| {
                            let _ = show(ui, &mut probe.state);
                        });
                    probe.bottom = Some(bottom.response.rect);
                    let central = egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ui, |_ui| {});
                    probe.central = Some(central.response.rect);
                },
                LayoutProbe {
                    state: QuestionState::new(ONE).unwrap(),
                    bottom: None,
                    central: None,
                },
            );
        harness.run();
        let bottom = harness.state().bottom.expect("bottom panel drawn");
        let central = harness.state().central.expect("central panel drawn");
        assert!(
            bottom.height() < 350.0,
            "question panel grew too tall: {}",
            bottom.height()
        );
        assert!(
            central.bottom() <= bottom.top() + 1.0,
            "central panel overlaps the bottom panel: central bottom {}, bottom top {}",
            central.bottom(),
            bottom.top()
        );
        assert!(
            central.height() > 300.0,
            "central panel collapsed: {}",
            central.height()
        );
    }
}
