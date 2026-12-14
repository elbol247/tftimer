//! The release notes, compiled into the binary from `CHANGELOG.md`, so the
//! page always shows the notes of the version that is actually running.
//!
//! Only the subset of Markdown the changelog uses is understood:
//! `## [x.y.z] - YYYY-MM-DD` starts a release, `### Added` (etc.) a section,
//! `- ` an item (indented lines continue it), other text is a note on the
//! release. `[Unreleased]` and the link references at the bottom are left out.
//! Item and note text stays Markdown (`code`, **bold**); the page renders it.

use serde::Serialize;
use std::sync::OnceLock;
use utoipa::ToSchema;

const SOURCE: &str = include_str!("../CHANGELOG.md");

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct Release {
    /// e.g. "1.3.1"
    pub version: String,
    /// Release date "YYYY-MM-DD", if the heading has one.
    pub date: Option<String>,
    /// Paragraphs that are not part of a section (e.g. "First stable release.").
    pub notes: Vec<String>,
    pub sections: Vec<Section>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct Section {
    /// "Added", "Changed", "Fixed", "Removed", ...
    pub title: String,
    pub items: Vec<String>,
}

/// The released versions, newest first (as written in `CHANGELOG.md`).
pub fn releases() -> &'static [Release] {
    static PARSED: OnceLock<Vec<Release>> = OnceLock::new();
    PARSED.get_or_init(|| parse(SOURCE))
}

/// The release date of `version`, if it is in the changelog.
pub fn release_date(version: &str) -> Option<&'static str> {
    releases().iter().find(|r| r.version == version)?.date.as_deref()
}

/// Where the next text line goes.
enum Open {
    Nothing,
    Note,
    Item,
}

pub fn parse(source: &str) -> Vec<Release> {
    let mut releases: Vec<Release> = Vec::new();
    // False while inside [Unreleased] (or before the first release).
    let mut in_release = false;
    let mut open = Open::Nothing;
    for raw in source.lines() {
        let line = raw.trim_end();
        if let Some(heading) = line.strip_prefix("## ") {
            open = Open::Nothing;
            in_release = false;
            let heading = heading.trim();
            let Some(rest) = heading.strip_prefix('[') else { continue };
            let Some((version, after)) = rest.split_once(']') else { continue };
            if version.eq_ignore_ascii_case("unreleased") {
                continue;
            }
            let date = after.trim().trim_start_matches(['-', '–']).trim();
            releases.push(Release {
                version: version.trim().to_string(),
                date: (!date.is_empty()).then(|| date.to_string()),
                notes: Vec::new(),
                sections: Vec::new(),
            });
            in_release = true;
            continue;
        }
        if !in_release {
            continue;
        }
        let release = releases.last_mut().expect("in_release implies a release");
        if let Some(title) = line.strip_prefix("### ") {
            release.sections.push(Section { title: title.trim().to_string(), items: Vec::new() });
            open = Open::Nothing;
        } else if let Some(item) = line.strip_prefix("- ") {
            if release.sections.is_empty() {
                release.sections.push(Section { title: "Notes".into(), items: Vec::new() });
            }
            release.sections.last_mut().unwrap().items.push(item.trim().to_string());
            open = Open::Item;
        } else if line.trim().is_empty() {
            open = Open::Nothing;
        } else if line.starts_with('[') && line.contains("]: ") {
            // Link reference definitions (compare links): not shown.
            open = Open::Nothing;
        } else if line.starts_with(' ') && matches!(open, Open::Item) {
            let item = release.sections.last_mut().unwrap().items.last_mut().unwrap();
            item.push(' ');
            item.push_str(line.trim());
        } else if matches!(open, Open::Note) {
            let note = release.notes.last_mut().unwrap();
            note.push(' ');
            note.push_str(line.trim());
        } else {
            release.notes.push(line.trim().to_string());
            open = Open::Note;
        }
    }
    releases
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# Changelog

Intro text that is not part of any release.

## [Unreleased]

### Added
- Not released yet.

## [1.1.0] - 2026-12-08

### Added
- A feature with `code`
  spread over two lines.
- Another one.

### Fixed
- A fix.

## [1.0.0] - 2026-12-07

First stable release.

### Added
- Keys.

Earlier versions predate this changelog; see the
`release/*` tags.

[Unreleased]: https://example.com/compare/release/1.1.0...HEAD
[1.1.0]: https://example.com/compare/release/1.0.0...release/1.1.0
";

    #[test]
    fn parses_releases_sections_items_and_notes() {
        let r = parse(SAMPLE);
        assert_eq!(r.len(), 2, "Unreleased is left out");
        assert_eq!(r[0].version, "1.1.0");
        assert_eq!(r[0].date.as_deref(), Some("2026-12-08"));
        assert_eq!(r[0].sections.len(), 2);
        assert_eq!(r[0].sections[0].title, "Added");
        assert_eq!(r[0].sections[0].items, ["A feature with `code` spread over two lines.", "Another one."]);
        assert_eq!(r[0].sections[1].items, ["A fix."]);
        assert!(r[0].notes.is_empty());

        assert_eq!(r[1].version, "1.0.0");
        assert_eq!(r[1].sections[0].items, ["Keys."]);
        assert_eq!(
            r[1].notes,
            ["First stable release.", "Earlier versions predate this changelog; see the `release/*` tags."]
        );
    }

    #[test]
    fn the_real_changelog_parses() {
        let r = releases();
        assert!(!r.is_empty());
        assert!(r.iter().all(|rel| rel.version != "Unreleased"));
        assert!(r.iter().all(|rel| rel.date.is_some()), "every release heading has a date");
        assert!(r.iter().all(|rel| !rel.sections.is_empty()), "every release has notes");
        // Newest first, and no link references leak in as notes.
        assert!(r.iter().flat_map(|rel| &rel.notes).all(|n| !n.contains("]: http")));
    }

    #[test]
    fn running_version_is_released_or_newer() {
        // A released build finds its own date; a dev build ahead of the last
        // release simply has none.
        let current = env!("CARGO_PKG_VERSION");
        let newest = &releases()[0].version;
        if current == newest {
            assert!(release_date(current).is_some());
        }
    }
}
