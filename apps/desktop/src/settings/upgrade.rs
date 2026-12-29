//! What an update does once, remembered in `<data dir>/ui_state.json`: moving the settings to the
//! new appearance (keeping a backup) and opening the release notes. The marker lives outside
//! `settings.json`, so restoring a backup is not undone by the next launch.

use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::settings::update::parse_version;
use crate::settings::{changelog, config};

/// The appearance the settings are moved to. From before `RESET_BEFORE` the font and colors are
/// reset; a later one only gets the new default colors.
const APPEARANCE: u64 = 4;
const RESET_BEFORE: u64 = 2;
/// The release notes shipped in the app: one `## <version>` section per release, newest first
/// (`changelog.rs` has the format).
const CHANGELOG: &str = include_str!("../../../../CHANGELOG.md");

/// What this launch has to show.
#[derive(Debug, Default)]
pub struct Upgrade {
    /// The notes to open now, as markdown; `None` opens nothing.
    pub announce: Option<String>,
    /// Where the settings from before the last migration are.
    pub backup: Option<PathBuf>,
    pub warning: Option<String>,
}

#[derive(Debug, Default)]
struct State {
    appearance: u64,
    seen_version: Option<String>,
    backup: Option<PathBuf>,
}

impl State {
    fn parse(text: &str) -> Option<State> {
        let value: Value = serde_json::from_str(text).ok()?;
        let object = value.as_object()?;
        let string = |key| object.get(key).and_then(Value::as_str);
        Some(State {
            appearance: object.get("appearance").and_then(Value::as_u64)?,
            seen_version: string("seen_version").map(str::to_string),
            backup: string("settings_backup").map(PathBuf::from),
        })
    }

    fn to_json(&self) -> String {
        let backup = self.backup.as_ref().map(|p| p.to_string_lossy());
        let value = json!({
            "appearance": self.appearance,
            "seen_version": self.seen_version,
            "settings_backup": backup,
        });
        format!("{value:#}\n")
    }
}

/// Runs the migration still due for the settings file at `settings` and works out what version
/// `current` has to announce. Call it before the settings are first read. Blocking.
pub fn run(settings: &Path, current: &str) -> Upgrade {
    let state_path = settings.with_file_name("ui_state.json");
    let mut out = Upgrade::default();
    // A new install has neither file.
    let existing = settings.exists();
    let (mut state, recorded) = match std::fs::read_to_string(&state_path) {
        Ok(text) => match State::parse(&text) {
            Some(state) => (state, true),
            None => {
                // Nothing says what was done, so the settings are left as they are.
                out.warning = Some("ui_state.json was invalid and has been rewritten".into());
                let state = State {
                    appearance: APPEARANCE,
                    seen_version: Some(current.to_string()),
                    backup: None,
                };
                (state, true)
            }
        },
        Err(e) if e.kind() == ErrorKind::NotFound => (State::default(), false),
        Err(e) => {
            out.warning = Some(format!("cannot read ui_state.json ({e})"));
            return out;
        }
    };
    let mut migrated = false;
    if state.appearance < APPEARANCE {
        if !existing {
            state.appearance = APPEARANCE;
        } else if state.appearance >= RESET_BEFORE {
            // Too small a change to announce; the file is still backed up.
            match rewrite(settings, current, config::with_new_colors) {
                Ok(_) => state.appearance = APPEARANCE,
                Err(e) => out.warning = Some(format!("settings were not updated: {e}")),
            }
        } else {
            match migrate(settings, current) {
                Ok(backup) => {
                    state.appearance = APPEARANCE;
                    migrated = backup.is_some();
                    state.backup = backup.or(state.backup);
                }
                // The marker stays unset, so the next launch tries again.
                Err(e) => out.warning = Some(format!("settings were not updated: {e}")),
            }
        }
    }
    // Needs no marker: the file itself says whether it predates terminal windows.
    let mut rebound = false;
    if existing {
        match rewrite(settings, current, config::with_terminal_keys) {
            // The appearance backup of this launch is older, so it stays the one on record.
            Ok(Some(backup)) => {
                rebound = true;
                if !migrated {
                    state.backup = Some(backup);
                }
            }
            Ok(None) => {}
            Err(e) => out.warning = Some(format!("settings were not updated: {e}")),
        }
    }
    let seen = state.seen_version.as_deref().and_then(parse_version);
    let now = parse_version(current);
    let newer = match seen {
        Some(seen) => now.is_some_and(|now| now > seen),
        None => !recorded && existing,
    };
    if newer && !migrated && !rebound {
        // A newer release that did not migrate settings must not claim an older backup is its own.
        state.backup = None;
    }
    if newer || migrated {
        // Everything since the version last seen; with none, or a migration on a seen one, this one.
        let since = seen.filter(|_| newer);
        out.announce = Some(notes(CHANGELOG, since, current)).filter(|n| !n.is_empty());
    }
    // A downgrade keeps the newest version seen, so coming back announces nothing.
    if seen.is_none() || newer {
        state.seen_version = Some(current.to_string());
    }
    // Recorded before the notes are on screen, so another process starting now does not repeat them.
    if let Err(e) = crate::workspace::editor::write_atomic(&state_path, &state.to_json()) {
        out.warning = Some(format!("cannot write ui_state.json ({e})"));
    }
    out.backup = state.backup.filter(|p| p.is_file());
    out
}

/// Gives the settings file the new appearance after backing it up. Returns the backup, or `None`
/// when there was nothing to change and none was made earlier.
fn migrate(settings: &Path, version: &str) -> Result<Option<PathBuf>, String> {
    match rewrite(settings, version, config::reset_appearance)? {
        Some(backup) => Ok(Some(backup)),
        None => Ok(Some(backup_path(settings, version)?).filter(|p| p.is_file())),
    }
}

fn backup_path(settings: &Path, version: &str) -> Result<PathBuf, String> {
    let name = settings
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or("the settings path has no file name")?;
    Ok(settings.with_file_name(format!("{name}.pre-{version}.bak")))
}

/// Applies `change` to the settings file after backing it up. Returns the backup, or `None` when
/// `change` left the text as it was.
fn rewrite(
    settings: &Path,
    version: &str,
    change: impl FnOnce(&str) -> Result<String, String>,
) -> Result<Option<PathBuf>, String> {
    let first = backup_path(settings, version)?;
    // The write replaces the file, so a symlinked settings.json is followed first.
    let target =
        std::fs::canonicalize(settings).map_err(|e| format!("cannot read settings.json ({e})"))?;
    let text =
        std::fs::read_to_string(&target).map_err(|e| format!("cannot read settings.json ({e})"))?;
    let next = change(&text)?;
    if next == text {
        return Ok(None);
    }
    let backup = back_up(&first, &text).map_err(|e| format!("could not back them up ({e})"))?;
    crate::workspace::editor::write_atomic(&target, &next)
        .map_err(|e| format!("could not write settings.json ({e})"))?;
    Ok(Some(backup))
}

/// Saves `text` at `first`, or at the first numbered name after it that is free. An existing
/// backup is never overwritten; one already holding `text` is reused.
fn back_up(first: &Path, text: &str) -> std::io::Result<PathBuf> {
    let mut path = first.to_path_buf();
    for n in 1.. {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                let written = file
                    .write_all(text.as_bytes())
                    .and_then(|()| file.sync_all());
                if let Err(e) = written {
                    // A partial backup must not pass for the real one.
                    if let Err(e) = std::fs::remove_file(&path) {
                        tracing::warn!(error = %e, "could not remove a partial backup");
                    }
                    return Err(e);
                }
                return Ok(path);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                if std::fs::read_to_string(&path)? == text {
                    return Ok(path);
                }
                let mut numbered = first.as_os_str().to_owned();
                numbered.push(format!(".{n}"));
                path = numbered.into();
            }
            Err(e) => return Err(e),
        }
    }
    Err(ErrorKind::AlreadyExists.into())
}

/// The notes of the running version, for reopening them.
pub fn current_notes() -> String {
    notes(CHANGELOG, None, crate::settings::update::CURRENT_VERSION)
}

/// The sections of `changelog` after version `since` up to `current`, newest first; without
/// `since`, the one of `current`.
fn notes(changelog: &str, since: Option<(u64, u64, u64)>, current: &str) -> String {
    let Some(current) = parse_version(current) else {
        return String::new();
    };
    let mut out = String::new();
    let mut wanted = false;
    for line in changelog.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            wanted = changelog::heading_version(heading).is_some_and(|v| match since {
                Some(since) => v > since && v <= current,
                None => v == current,
            });
        }
        if wanted {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.trim_end().to_string()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::settings::config::Config;

    /// Settings as an earlier version left them, with a custom color and other choices.
    const OLD: &str = "{\n  \"font_family\": \"JetBrains Mono\",\n  \"font_size\": 15,\n  \"show_whitespace\": false,\n  \"theme_mode\": \"light\",\n  \"theme\": {\n    \"bg_window\": \"#342c2c\"\n  },\n  \"theme_light\": {\"text\": \"#000000\"}\n}\n";

    struct Dir(PathBuf);

    impl Dir {
        fn new(settings: Option<&str>) -> Dir {
            let dir = std::env::temp_dir().join(format!("xade-upgrade-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            let dir = Dir(dir);
            if let Some(text) = settings {
                std::fs::write(dir.settings(), text).unwrap();
            }
            dir
        }

        fn settings(&self) -> PathBuf {
            self.0.join("settings.json")
        }

        fn read(&self, name: &str) -> String {
            std::fs::read_to_string(self.0.join(name)).unwrap()
        }

        fn state(&self, seen: &str) {
            let text = format!("{{\"appearance\": {APPEARANCE}, \"seen_version\": \"{seen}\"}}");
            std::fs::write(self.0.join("ui_state.json"), text).unwrap();
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const VERSION: &str = crate::settings::update::CURRENT_VERSION;

    #[test]
    fn a_new_install_is_only_recorded() {
        let dir = Dir::new(None);
        let up = run(&dir.settings(), VERSION);
        assert_eq!((up.announce, up.backup, up.warning), (None, None, None));
        assert!(!dir.settings().exists());
        // The settings written afterwards are not taken for old ones.
        config::load(&dir.settings());
        let up = run(&dir.settings(), VERSION);
        assert_eq!((up.announce, up.backup), (None, None));
    }

    #[test]
    fn an_update_resets_font_and_colors_once_after_a_backup() {
        let dir = Dir::new(Some(OLD));
        let up = run(&dir.settings(), VERSION);
        let backup = up.backup.clone().unwrap();
        assert_eq!(
            backup,
            dir.0.join(format!("settings.json.pre-{VERSION}.bak"))
        );
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), OLD);
        assert_eq!(up.warning, None);
        assert!(up.announce.unwrap().starts_with(&format!("## {VERSION}")));
        let cfg = Config::parse(&dir.read("settings.json")).unwrap();
        let fresh = Config::default();
        assert_eq!(cfg.font_family, fresh.font_family);
        // The new font key is written where the user will look for it.
        assert!(dir
            .read("settings.json")
            .contains("\"font_family\": \"Inter\",\n  \"code_font_family\": \"JetBrains Mono\","));
        assert_eq!(
            (&cfg.theme, &cfg.theme_light),
            (&fresh.theme, &fresh.theme_light)
        );
        // Every other choice stays.
        assert_eq!(cfg.font_size, 15.0);
        assert!(!cfg.show_whitespace);
        assert!(dir
            .read("settings.json")
            .contains("\"show_whitespace\": false,\n  \"word_wrap\": true,"));
        assert_eq!(cfg.theme_mode, crate::settings::theme::Mode::Light);
        // The next launch announces nothing, keeps later changes and still knows the backup.
        std::fs::write(dir.settings(), "{\"font_family\": \"Menlo\"}").unwrap();
        let again = run(&dir.settings(), VERSION);
        assert_eq!((again.announce, again.backup), (None, Some(backup)));
        assert_eq!(dir.read("settings.json"), "{\"font_family\": \"Menlo\"}");
    }

    #[test]
    fn old_default_colors_are_moved_once_and_custom_ones_stay() {
        let old = "{\n  \"font_family\": \"Menlo\",\n  \"theme\": {\"bg_file\": \"#131416\", \"bg_sidebar\": \"#131417\", \"text\": \"#ffffff\"},\n  \"theme_light\": {\"bg_sidebar\": \"#abcdef\"}\n}\n";
        let dir = Dir::new(Some(old));
        let state = format!("{{\"appearance\": 2, \"seen_version\": \"{VERSION}\"}}");
        std::fs::write(dir.0.join("ui_state.json"), state).unwrap();
        let up = run(&dir.settings(), VERSION);
        assert_eq!((up.announce, up.backup, up.warning), (None, None, None));
        let moved = old
            .replace("#131417", "#0c0d0f")
            .replace("#131416", "#0c0d0f");
        assert_eq!(dir.read("settings.json"), moved);
        assert_eq!(dir.read(&format!("settings.json.pre-{VERSION}.bak")), old);
        // Picked again by hand, it stays.
        std::fs::write(dir.settings(), old).unwrap();
        run(&dir.settings(), VERSION);
        assert_eq!(dir.read("settings.json"), old);
    }

    #[test]
    fn a_restored_backup_stays_restored() {
        let dir = Dir::new(Some(OLD));
        let backup = run(&dir.settings(), VERSION).backup.unwrap();
        std::fs::copy(&backup, dir.settings()).unwrap();
        run(&dir.settings(), VERSION);
        assert_eq!(dir.read("settings.json"), OLD);
    }

    #[test]
    fn an_existing_backup_is_never_overwritten() {
        let dir = Dir::new(Some(OLD));
        let name = format!("settings.json.pre-{VERSION}.bak");
        std::fs::write(dir.0.join(&name), "an earlier one").unwrap();
        let backup = run(&dir.settings(), VERSION).backup.unwrap();
        assert_eq!(backup, dir.0.join(format!("{name}.1")));
        assert_eq!(dir.read(&name), "an earlier one");
        assert_eq!(std::fs::read_to_string(backup).unwrap(), OLD);
        // A second process that finds the settings already moved keeps pointing at a backup.
        std::fs::remove_file(dir.0.join("ui_state.json")).unwrap();
        std::fs::write(dir.0.join(&name), OLD).unwrap();
        let second = run(&dir.settings(), VERSION);
        assert_eq!(second.backup, Some(dir.0.join(name)));
        assert!(!dir
            .0
            .join(format!("settings.json.pre-{VERSION}.bak.2"))
            .exists());
    }

    #[test]
    fn bad_json_and_a_failed_backup_change_nothing_and_retry() {
        let dir = Dir::new(Some("{ nope"));
        let up = run(&dir.settings(), VERSION);
        assert!(up.warning.unwrap().contains("not updated"));
        assert_eq!(dir.read("settings.json"), "{ nope");
        std::fs::write(dir.settings(), OLD).unwrap();
        // A folder where the backup goes: it cannot be written.
        let blocked = dir.0.join(format!("settings.json.pre-{VERSION}.bak"));
        std::fs::create_dir(&blocked).unwrap();
        let up = run(&dir.settings(), VERSION);
        assert!(up.warning.unwrap().contains("back them up"));
        assert_eq!(up.backup, None);
        assert_eq!(dir.read("settings.json"), OLD);
        std::fs::remove_dir(&blocked).unwrap();
        // The retry says where the backup went, although these notes were already shown.
        let up = run(&dir.settings(), VERSION);
        assert_eq!(up.backup, Some(blocked));
        assert!(up.announce.is_some());
        assert_ne!(dir.read("settings.json"), OLD);
    }

    #[test]
    fn notes_open_once_per_newer_version_and_never_on_a_downgrade() {
        let dir = Dir::new(Some("{}"));
        dir.state("0.1.0");
        assert!(run(&dir.settings(), VERSION).announce.is_some());
        assert_eq!(run(&dir.settings(), VERSION).announce, None);
        assert_eq!(run(&dir.settings(), "0.1.0").announce, None);
        assert_eq!(run(&dir.settings(), VERSION).announce, None);
    }

    #[test]
    fn a_later_version_without_migration_clears_the_old_backup_and_deleted_backups_are_hidden() {
        let dir = Dir::new(Some(OLD));
        let backup = run(&dir.settings(), VERSION).backup.unwrap();
        assert!(backup.is_file());
        // Deleting the backup hides it from What's new on the same version.
        std::fs::remove_file(&backup).unwrap();
        assert_eq!(run(&dir.settings(), VERSION).backup, None);
        // Recreating it and upgrading to a newer version that does not migrate clears it.
        std::fs::write(&backup, OLD).unwrap();
        assert_eq!(run(&dir.settings(), "99.0.0").backup, None);
        assert_eq!(run(&dir.settings(), "99.0.0").backup, None);
    }

    #[test]
    fn an_invalid_state_file_never_resets_the_settings() {
        let dir = Dir::new(Some(OLD));
        std::fs::write(dir.0.join("ui_state.json"), "?").unwrap();
        let up = run(&dir.settings(), VERSION);
        assert!(up.warning.is_some() && up.announce.is_none());
        assert_eq!(dir.read("settings.json"), OLD);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_settings_file_stays_a_link() {
        let dir = Dir::new(None);
        let real = dir.0.join("dotfiles.json");
        std::fs::write(&real, OLD).unwrap();
        std::os::unix::fs::symlink(&real, dir.settings()).unwrap();
        run(&dir.settings(), VERSION);
        assert!(std::fs::symlink_metadata(dir.settings())
            .unwrap()
            .is_symlink());
        assert_ne!(std::fs::read_to_string(real).unwrap(), OLD);
    }

    /// A settings file written before terminal windows, whose shortcuts are all spelled out.
    fn before_terminals(multi: &str, extra: &str) -> String {
        format!(
            "{{\n  \"restore_windows\": true,\n  \"shortcuts\": {{\n    \"new_session\": \"cmd+t\",\n    \"new_multi_session\": \"{multi}\"{extra}\n  }}\n}}\n"
        )
    }

    /// The shortcuts of `text` after an update, which must still parse.
    fn updated(text: &str) -> (String, String, String) {
        let dir = Dir::new(Some(text));
        dir.state(VERSION);
        let up = run(&dir.settings(), VERSION);
        assert_eq!(up.warning, None);
        assert_eq!(up.announce, None);
        assert_eq!(std::fs::read_to_string(up.backup.unwrap()).unwrap(), text);
        let next = dir.read("settings.json");
        Config::parse(&next).unwrap();
        // A second launch changes nothing.
        run(&dir.settings(), VERSION);
        assert_eq!(dir.read("settings.json"), next);
        let value: Value = serde_json::from_str(&next).unwrap();
        let key = |name: &str| value["shortcuts"][name].as_str().unwrap().to_string();
        assert!(value.as_object().unwrap().contains_key("terminal_shell"));
        (key("new_multi_session"), key("new_terminal"), next)
    }

    #[test]
    fn the_default_multi_session_shortcut_gives_way_to_the_terminal() {
        let (multi, terminal, text) = updated(&before_terminals("cmd+shift+t", ""));
        assert_eq!(
            (multi.as_str(), terminal.as_str()),
            ("cmd+shift+n", "cmd+shift+t")
        );
        assert!(text.contains("\"restore_windows\": true,\n  \"terminal_shell\": null,"));
    }

    #[test]
    fn a_users_own_bindings_never_end_up_clashing() {
        let (multi, terminal, _) = updated(&before_terminals("cmd+shift+m", ""));
        assert_eq!(
            (multi.as_str(), terminal.as_str()),
            ("cmd+shift+m", "cmd+shift+t")
        );
        // Cmd+Shift+N taken: the multi-session keeps its keys and the terminal gets others.
        let taken = ",\n    \"new_file\": \"cmd+shift+n\"";
        let (multi, terminal, _) = updated(&before_terminals("cmd+shift+t", taken));
        assert_eq!(
            (multi.as_str(), terminal.as_str()),
            ("cmd+shift+t", "cmd+alt+t")
        );
    }

    #[test]
    fn settings_without_shortcuts_or_already_updated_are_left_alone() {
        let done = before_terminals("cmd+shift+t", ",\n    \"new_terminal\": \"cmd+j\"");
        for text in ["{}", "{\"font_size\": 15}", done.as_str()] {
            assert_eq!(config::with_terminal_keys(text).unwrap(), text);
        }
    }

    #[test]
    fn notes_cover_what_was_missed() {
        let log = "# Changelog\n\n## 0.3.0\n- c\n\n## 0.2.0\n- b\n\n## 0.1.0\n- a\n";
        assert_eq!(notes(log, None, "0.2.0"), "## 0.2.0\n- b");
        assert_eq!(
            notes(log, Some((0, 1, 0)), "0.3.0"),
            "## 0.3.0\n- c\n\n## 0.2.0\n- b"
        );
        assert_eq!(notes(log, Some((0, 2, 0)), "0.2.0"), "");
        let dated = "## 0.3.0 - 2026-12-20\n### New\n- c\n\n## 0.2.0\n- b\n";
        assert_eq!(
            notes(dated, Some((0, 2, 0)), "0.3.0"),
            "## 0.3.0 - 2026-12-20\n### New\n- c"
        );
    }

    #[test]
    fn the_changelog_has_notes_for_this_version() {
        assert!(
            current_notes().lines().count() > 1,
            "add a `## {VERSION}` section to CHANGELOG.md"
        );
    }

    /// The newest release written before releases had a date and sections.
    const LAST_PLAIN: (u64, u64, u64) = (0, 47, 4);

    #[test]
    fn the_changelog_is_dated_and_in_sections_after_the_last_plain_release() {
        let releases = changelog::parse(CHANGELOG);
        let headings = CHANGELOG.lines().filter(|l| l.starts_with("## ")).count();
        assert_eq!(releases.len(), headings, "a `## ` heading names no version");
        for release in &releases {
            let version = release.version.as_deref().unwrap();
            if parse_version(version).unwrap() <= LAST_PLAIN {
                continue;
            }
            assert!(
                release.date.is_some(),
                "write the heading as `## {version} - <YYYY-MM-DD>`"
            );
            let named = release.sections.iter().all(|s| {
                matches!(
                    s.kind,
                    changelog::Kind::New | changelog::Kind::Improvements | changelog::Kind::Fixes
                )
            });
            assert!(
                named && !release.sections.is_empty(),
                "{version}: put every entry under `### New ✨`, `### Improvements 🙌` or `### Bug Fixes 🐛`"
            );
        }
    }
}
