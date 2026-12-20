//! Release notes as data. `CHANGELOG.md` has one `## <version> - <YYYY-MM-DD>` heading per
//! release, with its entries under `### New`, `### Improvements` and `### Bug Fixes`; the releases
//! written before that have neither a date nor sections. A GitHub release body is one release's
//! text without the version heading.

use chrono::NaiveDate;

use crate::settings::update::parse_version;

/// What a section's entries are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    New,
    Improvements,
    Fixes,
    /// A heading with no name here; drawn with its own title.
    Other,
    /// Entries under no heading.
    Plain,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub kind: Kind,
    /// The heading without its emoji; empty for `Kind::Plain`.
    pub title: String,
    /// Markdown.
    pub body: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Release {
    /// `None` for notes under no version heading, such as a release body.
    pub version: Option<String>,
    pub date: Option<NaiveDate>,
    pub sections: Vec<Section>,
}

/// The version a `## ` heading names, whatever follows it.
pub fn heading_version(heading: &str) -> Option<(u64, u64, u64)> {
    parse_version(heading.split_whitespace().next()?)
}

/// The releases in `text`, in its order. A `## ` heading that names no version and every `### `
/// heading open a section; a `# ` title is dropped.
pub fn parse(text: &str) -> Vec<Release> {
    let mut releases: Vec<Release> = Vec::new();
    let mut fenced = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        } else if !fenced {
            if let Some(heading) = line.strip_prefix("## ") {
                match release(heading) {
                    Some(release) => releases.push(release),
                    None => last(&mut releases).sections.push(section(heading)),
                }
                continue;
            }
            if let Some(heading) = line.strip_prefix("### ") {
                last(&mut releases).sections.push(section(heading));
                continue;
            }
            if line.starts_with("# ") {
                continue;
            }
        }
        let sections = &mut last(&mut releases).sections;
        if sections.is_empty() {
            if line.trim().is_empty() {
                continue;
            }
            sections.push(Section {
                kind: Kind::Plain,
                title: String::new(),
                body: String::new(),
            });
        }
        if let Some(section) = sections.last_mut() {
            section.body.push_str(line);
            section.body.push('\n');
        }
    }
    for release in &mut releases {
        for section in &mut release.sections {
            section.body = section.body.trim_matches('\n').trim_end().to_string();
        }
        release.sections.retain(|s| !s.body.is_empty());
    }
    releases.retain(|r| r.version.is_some() || !r.sections.is_empty());
    releases
}

/// The notes of a GitHub release body: what is above its first `---` line. The release scripts
/// put the build note below that line, for the release page only.
pub fn parse_body(body: &str) -> Vec<Release> {
    let notes: Vec<&str> = body.lines().take_while(|l| l.trim() != "---").collect();
    parse(&notes.join("\n"))
}

/// The release being written to, opening one with no version when the text starts without a
/// version heading.
fn last(releases: &mut Vec<Release>) -> &mut Release {
    if releases.is_empty() {
        releases.push(Release::default());
    }
    let newest = releases.len() - 1;
    &mut releases[newest]
}

fn release(heading: &str) -> Option<Release> {
    heading_version(heading)?;
    let mut words = heading.split_whitespace();
    let version = words.next()?.trim_start_matches(['v', 'V']);
    Some(Release {
        version: Some(version.to_string()),
        date: words
            .next_back()
            .and_then(|w| NaiveDate::parse_from_str(w, "%Y-%m-%d").ok()),
        sections: Vec::new(),
    })
}

fn section(heading: &str) -> Section {
    let title = heading.trim_matches(|c: char| !c.is_alphanumeric());
    let kind = match title.to_lowercase().as_str() {
        "new" => Kind::New,
        "improvements" => Kind::Improvements,
        "bug fixes" | "fixes" => Kind::Fixes,
        _ => Kind::Other,
    };
    Section {
        kind,
        title: title.to_string(),
        body: String::new(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn kinds(release: &Release) -> Vec<Kind> {
        release.sections.iter().map(|s| s.kind).collect()
    }

    #[test]
    fn a_release_has_its_date_and_its_sections() {
        let log = "# Changelog\n\n## 1.2.0 - 2026-12-20\n\n### New ✨\n- **A**: one.\n  - nested\n\n### Improvements 🙌\n- two\n\n### Bug Fixes 🐛\n- three\n";
        let releases = parse(log);
        assert_eq!(releases.len(), 1);
        let release = &releases[0];
        assert_eq!(release.version.as_deref(), Some("1.2.0"));
        assert_eq!(release.date, NaiveDate::from_ymd_opt(2026, 12, 20));
        assert_eq!(kinds(release), [Kind::New, Kind::Improvements, Kind::Fixes]);
        assert_eq!(release.sections[0].title, "New");
        assert_eq!(release.sections[0].body, "- **A**: one.\n  - nested");
        assert_eq!(release.sections[2].body, "- three");
    }

    #[test]
    fn an_older_release_is_plain_entries_without_a_date() {
        let releases = parse("## 0.2.0\n\n- b\n- c\n\n## 0.1.0\nIntro:\n- a\n");
        assert_eq!(releases.len(), 2);
        assert_eq!(releases[0].date, None);
        assert_eq!(kinds(&releases[0]), [Kind::Plain]);
        assert_eq!(releases[0].sections[0].body, "- b\n- c");
        assert_eq!(releases[1].sections[0].body, "Intro:\n- a");
    }

    #[test]
    fn a_heading_with_no_name_here_keeps_its_title() {
        let releases = parse("## 1.0.0 - 2026-01-02\n- loose\n### Known issues\n- one\n");
        assert_eq!(kinds(&releases[0]), [Kind::Plain, Kind::Other]);
        assert_eq!(releases[0].sections[1].title, "Known issues");
    }

    #[test]
    fn a_heading_inside_a_code_block_is_text() {
        let releases = parse("## 1.0.0\n- run:\n```\n## not a version\n```\n");
        assert_eq!(releases.len(), 1);
        assert!(releases[0].sections[0].body.contains("## not a version"));
    }

    #[test]
    fn a_release_body_has_no_version_and_ends_at_the_rule() {
        let body = "### New ✨\n- a thing\n\n## Fixes\n- fixed\n\n---\n\nAutomated build of abc.";
        let releases = parse_body(body);
        assert_eq!(releases.len(), 1);
        assert_eq!(releases[0].version, None);
        assert_eq!(kinds(&releases[0]), [Kind::New, Kind::Fixes]);
        assert_eq!(releases[0].sections[1].body, "- fixed");
        // A body from before the sections is shown as it is.
        let old = parse_body("Automated build of abc. Unsigned.");
        assert_eq!(kinds(&old[0]), [Kind::Plain]);
        assert!(parse_body("").is_empty());
    }

    #[test]
    fn a_heading_names_its_version_whatever_follows() {
        assert_eq!(heading_version("0.45.0 - 2026-12-20"), Some((0, 45, 0)));
        assert_eq!(heading_version("v0.45.0"), Some((0, 45, 0)));
        assert_eq!(heading_version("New"), None);
    }
}
