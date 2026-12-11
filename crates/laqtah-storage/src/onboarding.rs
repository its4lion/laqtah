//! First-run onboarding completion.
//!
//! The interface owns the flow, but the record belongs with the other application
//! configuration: one small JSON file in the config directory. It is deliberately not part of
//! the capture contract, because nothing about recording depends on whether the introduction
//! was shown.

use crate::storage;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The file that records whether the introduction ran.
pub const FILE: &str = "onboarding.json";

/// Version of the onboarding record. Additive changes keep reading older files.
pub const VERSION: u32 = 1;

/// What happened the last time the introduction was finished.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OnboardingRecord {
    pub version: u32,
    /// The flow reached Done or was skipped. Either way it does not open on the next launch.
    pub completed: bool,
    /// The person chose Skip instead of finishing the walkthrough.
    pub skipped: bool,
    /// Seconds since the Unix epoch when the flow was last finished.
    pub completed_at_unix: Option<u64>,
}

impl Default for OnboardingRecord {
    fn default() -> Self {
        Self {
            version: VERSION,
            completed: false,
            skipped: false,
            completed_at_unix: None,
        }
    }
}

impl OnboardingRecord {
    /// Reads the record from the app config directory. A missing, unreadable or newer file is
    /// treated as an unfinished introduction so a first launch still explains the app.
    pub fn load() -> Self {
        storage::config_dir().ok().and_then(|root| Self::load_from(&root)).unwrap_or_default()
    }

    /// Reads one record from `root`, or `None` when there is nothing usable there.
    pub fn load_from(root: &Path) -> Option<Self> {
        let record: Self = storage::read_json(&root.join(FILE)).ok()?;
        (record.version <= VERSION).then_some(record)
    }

    /// Marks the introduction finished and persists it in the app config directory. `skipped`
    /// keeps the reason Skip was used distinct from reaching the final step.
    pub fn finish(&mut self, skipped: bool) -> Result<()> {
        let root = storage::config_dir().context("Find the Laqtah config directory")?;
        self.finish_in(&root, skipped)
    }

    /// Marks the introduction finished and writes the record under `root`.
    pub fn finish_in(&mut self, root: &Path, skipped: bool) -> Result<()> {
        self.version = VERSION;
        self.completed = true;
        self.skipped = skipped;
        self.completed_at_unix = Some(storage::unix_seconds());
        self.save_to(root)
    }

    /// Writes the record to the app config directory.
    pub fn save(&self) -> Result<()> {
        let root = storage::config_dir().context("Find the Laqtah config directory")?;
        self.save_to(&root)
    }

    /// Writes the record under `root`.
    pub fn save_to(&self, root: &Path) -> Result<()> {
        storage::write_json(&root.join(FILE), self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root() -> std::path::PathBuf {
        let root = std::env::temp_dir().join(storage::new_clip_id());
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn a_missing_file_is_an_unfinished_introduction() {
        let root = temp_root();
        assert_eq!(OnboardingRecord::load_from(&root), None);
        assert!(!OnboardingRecord::default().completed);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn completing_and_skipping_both_persist_and_stay_distinguishable() {
        let root = temp_root();

        let mut completed = OnboardingRecord::default();
        completed.finish_in(&root, false).unwrap();
        let loaded = OnboardingRecord::load_from(&root).unwrap();
        assert!(loaded.completed);
        assert!(!loaded.skipped);
        assert!(loaded.completed_at_unix.is_some());

        let mut skipped = OnboardingRecord::default();
        skipped.finish_in(&root, true).unwrap();
        let loaded = OnboardingRecord::load_from(&root).unwrap();
        assert!(loaded.completed);
        assert!(loaded.skipped);

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_damaged_or_newer_record_does_not_block_the_introduction() {
        let root = temp_root();
        std::fs::write(root.join(FILE), "not json").unwrap();
        assert_eq!(OnboardingRecord::load_from(&root), None);

        let newer = OnboardingRecord { version: VERSION + 1, completed: true, ..Default::default() };
        newer.save_to(&root).unwrap();
        assert_eq!(OnboardingRecord::load_from(&root), None);

        std::fs::remove_dir_all(root).unwrap();
    }
}
