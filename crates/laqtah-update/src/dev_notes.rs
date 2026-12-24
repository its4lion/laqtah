//! Dev-channel notes.
//!
//! The feed publishes `dev-notes.json` with one entry per dev build. The app reads the history
//! and shows only the changes between the running build and the offered one.

use anyhow::{Context, Result, bail};
use laqtah_contract::UpdateChange;
use serde::{Deserialize, Serialize};

use super::{load_text, normalize_version};

/// How many changes the interface keeps from one update.
const MAX_CHANGES: usize = 40;
/// The longest title the interface keeps.
const MAX_TITLE: usize = 200;

/// The dev-notes document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DevNotes {
    pub schema: u32,
    pub builds: Vec<DevBuild>,
}

impl Default for DevNotes {
    fn default() -> Self {
        Self { schema: 1, builds: Vec::new() }
    }
}

/// One dev build and the changes it introduced.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DevBuild {
    pub version: String,
    pub commit: String,
    pub published_at: String,
    pub items: Vec<DevItem>,
}

/// One user-facing change.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DevItem {
    pub title: String,
    pub url: String,
}

/// Parses a dev-notes document.
pub fn parse_dev_notes(json: &str) -> Result<DevNotes> {
    let notes: DevNotes = serde_json::from_str(json).context("The dev notes are not valid JSON")?;
    if notes.schema != 1 {
        bail!("Unsupported dev-notes schema: {}", notes.schema);
    }
    Ok(notes)
}

/// Reads dev notes from HTTPS or a local file.
pub fn load_dev_notes(source: &str) -> Result<DevNotes> {
    let body = load_text(source, "dev notes")?;
    parse_dev_notes(&body)
}

/// Returns the changes between `running` and `offered`, newest first.
///
/// An empty result means the history does not contain the offered build, or there is nothing
/// between the two builds. The caller keeps the normal release notes in that case.
pub fn changes_since(notes: &DevNotes, running: &str, offered: &str) -> Vec<UpdateChange> {
    let running = normalize_version(running).ok();
    let offered = normalize_version(offered).ok();
    if offered.is_none() {
        return Vec::new();
    }
    let matches = |build: &DevBuild, version: &Option<semver::Version>| {
        version
            .as_ref()
            .is_some_and(|version| normalize_version(&build.version).ok().as_ref() == Some(version))
    };
    let mut started = false;
    let mut changes = Vec::new();
    for build in &notes.builds {
        if !started {
            if !matches(build, &offered) {
                continue;
            }
            started = true;
        }
        if matches(build, &running) {
            break;
        }
        for item in &build.items {
            let title = clean_title(&item.title);
            if title.is_empty() || !item.url.starts_with("https://") {
                continue;
            }
            if changes.iter().any(|change: &UpdateChange| change.title == title) {
                continue;
            }
            changes.push(UpdateChange { title, url: item.url.clone() });
            if changes.len() >= MAX_CHANGES {
                return changes;
            }
        }
    }
    changes
}

/// Formats the changes introduced by one build for the running What's New panel.
pub fn notes_for_build(notes: &DevNotes, version: &str) -> String {
    let wanted = normalize_version(version).ok();
    let Some(build) = notes.builds.iter().find(|build| {
        wanted
            .as_ref()
            .is_some_and(|wanted| normalize_version(&build.version).ok().as_ref() == Some(wanted))
    }) else {
        return String::new();
    };
    let mut lines = Vec::new();
    for item in &build.items {
        let title = clean_title(&item.title);
        if title.is_empty() {
            continue;
        }
        lines.push(format!("- {title}"));
        if lines.len() >= MAX_CHANGES {
            break;
        }
    }
    if lines.is_empty() { String::new() } else { format!("### Changes\n\n{}", lines.join("\n")) }
}

fn clean_title(raw: &str) -> String {
    raw.chars()
        .filter(|character| !character.is_control())
        .take(MAX_TITLE)
        .collect::<String>()
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
      "schema": 1,
      "builds": [
        {"version":"0.3.0-dev.3","commit":"c3","published_at":"t3","items":[
          {"title":"Third change","url":"https://github.com/its4lion/laqtah/pull/3"}
        ]},
        {"version":"0.3.0-dev.2","commit":"c2","published_at":"t2","items":[
          {"title":"Second change","url":"https://github.com/its4lion/laqtah/pull/2"},
          {"title":"Third change","url":"https://github.com/its4lion/laqtah/pull/3"}
        ]},
        {"version":"0.3.0-dev.1","commit":"c1","published_at":"t1","items":[
          {"title":"First change","url":"https://github.com/its4lion/laqtah/pull/1"}
        ]}
      ]
    }"#;

    #[test]
    fn changes_stop_at_the_running_build_and_drop_duplicates() {
        let notes = parse_dev_notes(SAMPLE).unwrap();
        let changes = changes_since(&notes, "0.3.0-dev.1", "0.3.0-dev.3");
        let titles: Vec<&str> = changes.iter().map(|change| change.title.as_str()).collect();
        assert_eq!(titles, ["Third change", "Second change"]);
        assert!(changes.iter().all(|change| change.url.starts_with("https://")));
    }

    #[test]
    fn an_unknown_offered_build_has_no_changes() {
        let notes = parse_dev_notes(SAMPLE).unwrap();
        assert!(changes_since(&notes, "0.3.0-dev.1", "9.9.9").is_empty());
        assert!(changes_since(&notes, "0.3.0-dev.3", "0.3.0-dev.3").is_empty());
    }

    #[test]
    fn an_unknown_running_build_shows_the_offered_build_and_older_entries() {
        let notes = parse_dev_notes(SAMPLE).unwrap();
        let changes = changes_since(&notes, "0.1.0", "0.3.0-dev.3");
        let titles: Vec<&str> = changes.iter().map(|change| change.title.as_str()).collect();
        assert_eq!(titles, ["Third change", "Second change", "First change"]);
    }

    #[test]
    fn the_running_build_formats_its_own_changes() {
        let notes = parse_dev_notes(SAMPLE).unwrap();
        assert_eq!(notes_for_build(&notes, "0.3.0-dev.3"), "### Changes\n\n- Third change");
        assert_eq!(
            notes_for_build(&notes, "v0.3.0-dev.2"),
            "### Changes\n\n- Second change\n- Third change"
        );
        assert!(notes_for_build(&notes, "0.3.0-dev.4").is_empty());
    }

    #[test]
    fn invalid_or_unsupported_documents_are_rejected() {
        assert!(parse_dev_notes("not json").is_err());
        assert!(parse_dev_notes(r#"{"schema":2,"builds":[]}"#).is_err());
    }

    #[test]
    fn a_local_dev_notes_file_is_read_without_a_network() {
        let root = std::env::temp_dir().join(laqtah_storage::storage::new_clip_id());
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("dev-notes.json");
        std::fs::write(&path, SAMPLE).unwrap();
        let notes = load_dev_notes(&path.to_string_lossy()).unwrap();
        assert_eq!(notes.builds.len(), 3);
        let notes = load_dev_notes(&format!("file://{}", path.display())).unwrap();
        assert_eq!(notes.builds[0].version, "0.3.0-dev.3");
        std::fs::remove_dir_all(root).unwrap();
    }
}
