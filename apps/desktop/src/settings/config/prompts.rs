//! The fork, diff review and team instructions prompt files.

use super::*;

/// Creates the default prompt files from the bundled text unless they already exist (an
/// edited or deleted-and-recreated file is never overwritten). Blocking.
pub fn ensure_default_prompts(data_dir: &Path) {
    for (file, text) in [
        (DEFAULT_FORK_PROMPT_FILE, BUNDLED_FORK_PROMPT),
        (DEFAULT_FORK_RESUME_PROMPT_FILE, BUNDLED_FORK_RESUME_PROMPT),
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
}

/// The bundled text of the prompt file named `file_name` (`fork-handoff.md`, ...), `None` for any
/// other name.
pub fn bundled_default(file_name: &str) -> Option<&'static str> {
    [
        (DEFAULT_FORK_PROMPT_FILE, BUNDLED_FORK_PROMPT),
        (DEFAULT_FORK_RESUME_PROMPT_FILE, BUNDLED_FORK_RESUME_PROMPT),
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
