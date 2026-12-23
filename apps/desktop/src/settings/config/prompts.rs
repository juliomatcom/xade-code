//! The fork, diff review, team instructions and rich-output prompt files.

use super::*;

/// Creates the default prompt files from the bundled text unless they already exist (an
/// edited or deleted-and-recreated file is never overwritten), and updates an unedited rich-output
/// note from an earlier version. Blocking.
pub fn ensure_default_prompts(data_dir: &Path) {
    for (file, text) in [
        (DEFAULT_FORK_PROMPT_FILE, BUNDLED_FORK_PROMPT),
        (DEFAULT_FORK_RESUME_PROMPT_FILE, BUNDLED_FORK_RESUME_PROMPT),
        (DEFAULT_RICH_OUTPUT_PROMPT_FILE, BUNDLED_RICH_OUTPUT_PROMPT),
        (DEFAULT_DIFF_REVIEW_PROMPT_FILE, BUNDLED_DIFF_REVIEW_PROMPT),
        (
            DEFAULT_TEAM_INSTRUCTIONS_PROMPT_FILE,
            BUNDLED_TEAM_INSTRUCTIONS_PROMPT,
        ),
    ] {
        let path = data_dir.join(file);
        let made = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| {
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)
            })
            .and_then(|mut f| std::io::Write::write_all(&mut f, text.as_bytes()));
        match made {
            Ok(()) => tracing::info!(file, "prompt file created"),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => tracing::warn!(error = %e, file, "could not create a prompt file"),
        }
    }
    update_rich_output_prompt(&data_dir.join(DEFAULT_RICH_OUTPUT_PROMPT_FILE));
}

/// Replaces the rich-output note with the bundled one when it still holds an earlier bundled text.
fn update_rich_output_prompt(path: &Path) {
    let current = match std::fs::read_to_string(path) {
        Ok(text) => text.replace("\r\n", "\n"),
        Err(e) => {
            tracing::warn!(error = %e, "could not read the rich-output prompt file");
            return;
        }
    };
    let unedited = PREVIOUS_RICH_OUTPUT_PROMPTS
        .iter()
        .any(|previous| previous.replace("\r\n", "\n").trim() == current.trim());
    if !unedited {
        return;
    }
    match crate::workspace::editor::write_atomic(path, BUNDLED_RICH_OUTPUT_PROMPT) {
        Ok(()) => tracing::info!("rich-output prompt file updated"),
        Err(e) => tracing::warn!(error = %e, "could not update the rich-output prompt file"),
    }
}

/// The bundled text of the prompt file named `file_name` (`fork-handoff.md`, ...), `None` for any
/// other name.
pub fn bundled_default(file_name: &str) -> Option<&'static str> {
    [
        (DEFAULT_FORK_PROMPT_FILE, BUNDLED_FORK_PROMPT),
        (DEFAULT_FORK_RESUME_PROMPT_FILE, BUNDLED_FORK_RESUME_PROMPT),
        (DEFAULT_RICH_OUTPUT_PROMPT_FILE, BUNDLED_RICH_OUTPUT_PROMPT),
        (DEFAULT_DIFF_REVIEW_PROMPT_FILE, BUNDLED_DIFF_REVIEW_PROMPT),
        (
            DEFAULT_TEAM_INSTRUCTIONS_PROMPT_FILE,
            BUNDLED_TEAM_INSTRUCTIONS_PROMPT,
        ),
    ]
    .into_iter()
    .find(|(file, _)| file.strip_prefix("prompts/") == Some(file_name))
    .map(|(_, text)| text)
}

/// The fork prompt in `path`, or the bundled one plus a warning when it is missing, empty or
/// unreadable. Blocking.
pub fn read_fork_prompt(path: Option<&Path>) -> (String, Option<String>) {
    read_prompt(path, BUNDLED_FORK_PROMPT, "Fork prompt")
}

/// The fork resume preamble in `path`, with the same fallback as `read_fork_prompt`. Blocking.
pub fn read_fork_resume_prompt(path: Option<&Path>) -> (String, Option<String>) {
    read_prompt(path, BUNDLED_FORK_RESUME_PROMPT, "Fork resume prompt")
}

/// The diff review instructions in `path`, with the same fallback as `read_fork_prompt`.
/// Blocking.
pub fn read_diff_review_prompt(path: Option<&Path>) -> (String, Option<String>) {
    read_prompt(path, BUNDLED_DIFF_REVIEW_PROMPT, "Diff review prompt")
}

/// What a model drafting team instructions is told, from `path`, with the same fallback as
/// `read_fork_prompt`. Blocking.
pub fn read_team_instructions_prompt(path: Option<&Path>) -> (String, Option<String>) {
    read_prompt(
        path,
        BUNDLED_TEAM_INSTRUCTIONS_PROMPT,
        "Team instructions prompt",
    )
}

/// The rich output note in `path`, `None` when the file is blank. A missing or unreadable one
/// falls back like `read_fork_prompt`. Blocking.
pub fn read_rich_output_prompt(path: &Path) -> (Option<String>, Option<String>) {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let text = text.trim();
            ((!text.is_empty()).then(|| text.to_string()), None)
        }
        Err(e) => (
            Some(BUNDLED_RICH_OUTPUT_PROMPT.trim().to_string()),
            Some(format!(
                "Rich output prompt {} cannot be read ({e}); using the bundled one",
                path.display()
            )),
        ),
    }
}

pub(super) fn read_prompt(
    path: Option<&Path>,
    bundled: &str,
    what: &str,
) -> (String, Option<String>) {
    let Some(path) = path else {
        return (bundled.to_string(), None);
    };
    let why = match std::fs::read_to_string(path) {
        Ok(text) if !text.trim().is_empty() => return (text, None),
        Ok(_) => "is empty".to_string(),
        Err(e) => format!("cannot be read ({e})"),
    };
    (
        bundled.to_string(),
        Some(format!(
            "{what} {} {why}; using the bundled one",
            path.display()
        )),
    )
}
