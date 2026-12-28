//! Converts file mentions in a user message for the provider prompt: stored and shown text keeps
//! `#path`, while the prompt sent to the provider gets `@path` for paths that exist.

use std::path::Path;

/// Trailing punctuation tried after the full unquoted token when the path does not exist as typed.
const TRAILING: &[char] = &[',', ';', ')', ']', '.', ':', '!', '?'];

/// Rewrites every `#path` / `#"path with spaces"` token whose path exists under `cwd` to `@path` /
/// `@"path with spaces"`. Only the symbol changes; every other byte stays as typed.
pub(crate) fn expand_file_mentions(text: &str, cwd: &Path) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        let after_boundary = i == 0
            || text[..i]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace);
        if ch != '#' || !after_boundary {
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        let after = i + 1;
        if let Some((path, end)) = quoted_path(text, after) {
            let exists = !path.is_empty() && cwd.join(path).exists();
            out.push(if exists { '@' } else { '#' });
            out.push_str(&text[after..end]);
            i = end;
        } else if let Some(end) = unquoted_end(text, after) {
            let token = &text[after..end];
            out.push(if token_exists(cwd, token) { '@' } else { '#' });
            out.push_str(token);
            i = end;
        } else {
            out.push('#');
            i = after;
        }
    }
    out
}

/// The quoted path after `#` and the index just past its closing quote.
fn quoted_path(text: &str, start: usize) -> Option<(&str, usize)> {
    let rest = text.get(start..)?;
    let inner = rest.strip_prefix('"')?;
    let close = inner.find('"')?;
    let end = start + 1 + close + 1;
    Some((&inner[..close], end))
}

/// The index just past a non-empty run of non-whitespace characters starting at `start`.
fn unquoted_end(text: &str, start: usize) -> Option<usize> {
    let mut end = start;
    for (off, ch) in text[start..].char_indices() {
        if ch.is_whitespace() {
            break;
        }
        end = start + off + ch.len_utf8();
    }
    (end > start).then_some(end)
}

fn token_exists(cwd: &Path, token: &str) -> bool {
    if cwd.join(token).exists() {
        return true;
    }
    let trimmed = token.trim_end_matches(TRAILING);
    !trimmed.is_empty() && trimmed != token && cwd.join(trimmed).exists()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn dir(files: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for file in files {
            let path = dir.path().join(file);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(path, "x").unwrap();
        }
        dir
    }

    #[test]
    fn only_existing_file_mentions_change_symbol() {
        let d = dir(&["a.rs", "src/main.rs", "path with spaces.rs"]);
        let cwd = d.path();
        assert_eq!(
            expand_file_mentions("Check #a.rs and #src/main.rs.", cwd),
            "Check @a.rs and @src/main.rs."
        );
        assert_eq!(
            expand_file_mentions("Open #\"path with spaces.rs\" please", cwd),
            "Open @\"path with spaces.rs\" please"
        );
        assert_eq!(
            expand_file_mentions("#a.rs\nnext\t#src/main.rs", cwd),
            "@a.rs\nnext\t@src/main.rs"
        );
        let abs = cwd.join("a.rs");
        assert_eq!(
            expand_file_mentions(&format!("see #{}", abs.display()), cwd),
            format!("see @{}", abs.display())
        );
    }

    #[test]
    fn non_files_stay_as_typed() {
        let d = dir(&["a.rs"]);
        let cwd = d.path();
        for text in [
            "#123",
            "# Title",
            "## T",
            "#include",
            "a#b",
            "#missing.rs",
            "#\"missing file.rs\"",
            "#\"\"",
            "fix #123",
            "##a.rs",
            "see (#a.rs)",
            "mail user#a.rs",
        ] {
            assert_eq!(expand_file_mentions(text, cwd), text, "{text:?}");
        }
    }

    #[test]
    fn unquoted_tokens_try_the_full_path_then_trim_trailing_punctuation() {
        let d = dir(&["a.rs", "a.rs,", "b.rs"]);
        let cwd = d.path();
        // The full token exists, so it wins over the trimmed one.
        assert_eq!(expand_file_mentions("#a.rs,", cwd), "@a.rs,");
        // Otherwise trailing punctuation is trimmed to find the file.
        for (punctuation, want) in [
            (",", "@b.rs,"),
            (";", "@b.rs;"),
            (")", "@b.rs)"),
            ("]", "@b.rs]"),
            (".", "@b.rs."),
            (":", "@b.rs:"),
            ("!", "@b.rs!"),
            ("?", "@b.rs?"),
            ("...!?", "@b.rs...!?"),
        ] {
            let text = format!("#b.rs{punctuation}");
            assert_eq!(expand_file_mentions(&text, cwd), want, "{text:?}");
        }
        // Quoted paths are taken literally, with no trailing trim.
        assert_eq!(expand_file_mentions("#\"b.rs,\"", cwd), "#\"b.rs,\"");
        // Only the # changes, not the punctuation or surrounding text.
        assert_eq!(
            expand_file_mentions("Done: #b.rs, next #a.rs).", cwd),
            "Done: @b.rs, next @a.rs)."
        );
    }

    #[test]
    fn quoted_paths_may_contain_spaces_and_punctuation() {
        let d = dir(&["a b.rs", "a #b.rs"]);
        let cwd = d.path();
        assert_eq!(
            expand_file_mentions("#\"a b.rs\" then #\"a #b.rs\"", cwd),
            "@\"a b.rs\" then @\"a #b.rs\""
        );
        // A quoted token with no closing quote falls back to a plain token and stays put.
        assert_eq!(expand_file_mentions("#\"a b.rs", cwd), "#\"a b.rs");
    }

    #[test]
    fn empty_or_hash_only_text_is_unchanged() {
        let d = dir(&[]);
        for text in ["", "#", "##", "plain text", "a#", "# a"] {
            assert_eq!(expand_file_mentions(text, d.path()), text, "{text:?}");
        }
    }
}
