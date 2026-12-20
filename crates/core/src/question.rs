//! A question a model asks the user through its tool, with options to pick from: what the tool
//! call carries, and the input it is answered with. Claude's `AskUserQuestion`.

use serde::Deserialize;
use serde_json::{Map, Value};

/// The tool's name.
pub const TOOL: &str = "AskUserQuestion";

/// Between the labels picked for one question that takes several.
const SEPARATOR: &str = ", ";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Question {
    pub question: String,
    /// A word or two naming the question.
    #[serde(default)]
    pub header: String,
    /// Several options can be picked.
    #[serde(default, rename = "multiSelect")]
    pub multi_select: bool,
    #[serde(default)]
    pub options: Vec<Choice>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Choice {
    pub label: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Deserialize)]
struct Input {
    questions: Vec<Question>,
}

/// The questions of a tool call's input; `None` when it has none to show.
pub fn parse(input_json: &str) -> Option<Vec<Question>> {
    let input: Input = serde_json::from_str(input_json).ok()?;
    (!input.questions.is_empty()).then_some(input.questions)
}

/// One question's answer from what was picked and typed: labels and text joined as the tool
/// reads them, `None` when there is neither.
pub fn answer(picked: &[&str], typed: &str) -> Option<String> {
    let typed = typed.trim();
    let parts: Vec<&str> = picked
        .iter()
        .copied()
        .chain((!typed.is_empty()).then_some(typed))
        .collect();
    (!parts.is_empty()).then(|| parts.join(SEPARATOR))
}

/// The input the tool is allowed with: `input_json` plus each question's answer, keyed by the
/// question's text. `None` when `input_json` is not an object.
pub fn answered(input_json: &str, answers: &[(String, String)]) -> Option<String> {
    let mut input: Map<String, Value> = serde_json::from_str(input_json).ok()?;
    let answers: Map<String, Value> = answers
        .iter()
        .map(|(question, answer)| (question.clone(), Value::String(answer.clone())))
        .collect();
    input.insert("answers".into(), Value::Object(answers));
    Some(Value::Object(input).to_string())
}

/// What was answered, from the tool result's structured output: `(question, answer)` in the
/// questions' order. Empty when nothing was answered.
pub fn answers(result_json: &str) -> Vec<(String, String)> {
    let Ok(Value::Object(result)) = serde_json::from_str(result_json) else {
        return Vec::new();
    };
    let Some(answers) = result.get("answers").and_then(Value::as_object) else {
        return Vec::new();
    };
    let asked = result
        .get("questions")
        .and_then(Value::as_array)
        .map(|questions| {
            questions
                .iter()
                .filter_map(|q| q.get("question").and_then(Value::as_str))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut out: Vec<(String, String)> = asked
        .iter()
        .filter_map(|q| Some(((*q).to_string(), answers.get(*q)?.as_str()?.to_string())))
        .collect();
    // An answer whose question is not listed still shows.
    for (question, answer) in answers {
        if let (false, Some(answer)) = (asked.contains(&question.as_str()), answer.as_str()) {
            out.push((question.clone(), answer.to_string()));
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const INPUT: &str = r#"{"questions":[
        {"question":"Which color do you prefer?","header":"Color","multiSelect":false,
         "options":[{"label":"Red","description":"Warm."},{"label":"Blue","description":"Cool."}]},
        {"question":"Which sizes do you want?","header":"Sizes","multiSelect":true,
         "options":[{"label":"Small"},{"label":"Large","description":"The largest."}]}]}"#;

    #[test]
    fn a_tool_input_gives_its_questions_and_options() {
        let questions = parse(INPUT).unwrap();
        assert_eq!(questions.len(), 2);
        assert_eq!(questions[0].header, "Color");
        assert!(!questions[0].multi_select && questions[1].multi_select);
        assert_eq!(questions[0].options[1].label, "Blue");
        assert_eq!(questions[1].options[0].description, "");
        assert_eq!(parse(r#"{"questions":[]}"#), None);
        assert_eq!(parse(r#"{"command":"ls"}"#), None);
        assert_eq!(parse("not json"), None);
    }

    #[test]
    fn an_answer_joins_what_was_picked_and_typed() {
        assert_eq!(answer(&["Blue"], ""), Some("Blue".into()));
        assert_eq!(
            answer(&["Small", "Large"], " "),
            Some("Small, Large".into())
        );
        assert_eq!(answer(&["Small"], " teal "), Some("Small, teal".into()));
        assert_eq!(answer(&[], "teal"), Some("teal".into()));
        assert_eq!(answer(&[], "  "), None);
    }

    #[test]
    fn the_answered_input_keeps_the_questions_and_adds_the_answers() {
        let answers = [
            ("Which color do you prefer?".to_string(), "Blue".to_string()),
            (
                "Which sizes do you want?".to_string(),
                "Small, Large".to_string(),
            ),
        ];
        let out: Value = serde_json::from_str(&answered(INPUT, &answers).unwrap()).unwrap();
        assert_eq!(out["questions"].as_array().unwrap().len(), 2);
        assert_eq!(out["answers"]["Which color do you prefer?"], "Blue");
        assert_eq!(out["answers"]["Which sizes do you want?"], "Small, Large");
        assert_eq!(answered("[1]", &answers), None);
    }

    #[test]
    fn a_result_lists_its_answers_in_the_questions_order() {
        let result = r#"{"questions":[{"question":"B?"},{"question":"A?"}],
            "answers":{"A?":"one","B?":"two"}}"#;
        assert_eq!(
            answers(result),
            [
                ("B?".to_string(), "two".to_string()),
                ("A?".to_string(), "one".to_string())
            ]
        );
        assert!(answers(r#"{"questions":[{"question":"A?"}]}"#).is_empty());
        assert!(answers("\"Error: denied\"").is_empty());
    }
}
