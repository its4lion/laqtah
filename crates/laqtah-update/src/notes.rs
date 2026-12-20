//! Release notes bundled with the binary.
//!
//! `CHANGELOG.md` is the single source for the in-app What's New panel. A stable build reads its
//! own version's section; a dev build reads `Unreleased`. The release workflow copies the same
//! text into the feed manifest, so the app and the updater never disagree about what changed.

use laqtah_contract::UpdateChannel;

const CHANGELOG: &str = include_str!("../../../CHANGELOG.md");

/// The notes bundled for a running build. Empty when the changelog has no matching section.
pub fn bundled_notes(version: &str, channel: UpdateChannel) -> String {
    release_notes(CHANGELOG, version, channel).unwrap_or_default()
}

/// Reads one section from a Markdown changelog.
///
/// `version` may include a leading `v`. Dev builds read `Unreleased`; a prerelease version also
/// reads `Unreleased` even when the channel is stable.
pub fn release_notes(markdown: &str, version: &str, channel: UpdateChannel) -> Option<String> {
    let version = version.trim();
    let version =
        version.strip_prefix('v').or_else(|| version.strip_prefix('V')).unwrap_or(version);
    if channel == UpdateChannel::Dev || version.contains('-') {
        return section(markdown, "Unreleased").filter(|body| !body.trim().is_empty());
    }
    section(markdown, version).filter(|body| !body.trim().is_empty())
}

fn section(markdown: &str, wanted: &str) -> Option<String> {
    let mut lines = markdown.lines();
    let mut body = Vec::new();
    let mut inside = false;
    for line in lines.by_ref() {
        if let Some(heading) = line.strip_prefix("## ") {
            if inside {
                break;
            }
            inside = heading_name(heading).is_some_and(|name| name == wanted);
            continue;
        }
        if inside {
            body.push(line);
        }
    }
    if !inside && body.is_empty() {
        return None;
    }
    Some(body.join("\n").trim().to_owned())
}

fn heading_name(heading: &str) -> Option<&str> {
    let heading = heading.trim();
    let name = if let Some(rest) = heading.strip_prefix('[') {
        rest.split_once(']')?.0
    } else {
        heading.split_once(" - ").map_or(heading, |(name, _)| name).trim()
    };
    Some(name.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# Changelog

Intro text.

## [Unreleased]

### Added

- A new switch.

## [1.2.3] - 2026-12-10

### Fixed

- A save race.

## [1.2.2] - 2026-12-01

- Older.
";

    #[test]
    fn a_stable_build_reads_its_own_version() {
        let notes = release_notes(SAMPLE, "v1.2.3", UpdateChannel::Stable).unwrap();
        assert!(notes.contains("A save race"));
        assert!(!notes.contains("A new switch"));
        assert!(!notes.contains("Older"));
    }

    #[test]
    fn a_dev_or_prerelease_build_reads_unreleased() {
        assert!(
            release_notes(SAMPLE, "1.2.3", UpdateChannel::Dev).unwrap().contains("A new switch")
        );
        assert!(
            release_notes(SAMPLE, "1.2.4-dev.1", UpdateChannel::Stable)
                .unwrap()
                .contains("A new switch")
        );
    }

    #[test]
    fn a_missing_section_is_empty_not_the_next_release() {
        assert!(release_notes(SAMPLE, "9.9.9", UpdateChannel::Stable).is_none());
        assert!(release_notes("# Changelog\n", "1.0.0", UpdateChannel::Stable).is_none());
    }

    #[test]
    fn the_bundled_changelog_covers_this_build() {
        let notes = bundled_notes(env!("CARGO_PKG_VERSION"), UpdateChannel::Stable);
        assert!(!notes.trim().is_empty(), "CHANGELOG.md needs a section for this version");
    }
}
