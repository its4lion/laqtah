//! First-run onboarding completion stored in `[onboarding]` of `config.toml`.

use crate::{config_file, storage};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// What happened the last time the introduction was finished.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OnboardingRecord {
    /// The flow reached Done or was skipped. Either way it does not open on the next launch.
    pub completed: bool,
    /// The person chose Skip instead of finishing the walkthrough.
    pub skipped: bool,
    /// Seconds since the Unix epoch when the flow was last finished.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completed_at_unix: Option<u64>,
}

impl OnboardingRecord {
    /// Reads the record from the app config file.
    pub fn load() -> Self {
        config_file::load().map_or_else(|_| Self::default(), |config| config.onboarding)
    }

    /// Reads one record from `root`, or `None` when there is no readable config there.
    pub fn load_from(root: &Path) -> Option<Self> {
        if !config_file::path(root).is_file() {
            return None;
        }
        config_file::load_from(root).ok().map(|config| config.onboarding)
    }

    /// Marks the introduction finished and persists it in `config.toml`.
    pub fn finish(&mut self, skipped: bool) -> Result<()> {
        let root = storage::config_dir().context("Find the Laqtah config directory")?;
        self.finish_in(&root, skipped)
    }

    /// Marks the introduction finished and writes the record under `root`.
    pub fn finish_in(&mut self, root: &Path, skipped: bool) -> Result<()> {
        self.completed = true;
        self.skipped = skipped;
        self.completed_at_unix = Some(storage::unix_seconds());
        self.save_to(root)
    }

    /// Writes the record to the app config file.
    pub fn save(&self) -> Result<()> {
        let root = storage::config_dir().context("Find the Laqtah config directory")?;
        self.save_to(&root)
    }

    /// Writes the record under `root`.
    pub fn save_to(&self, root: &Path) -> Result<()> {
        config_file::update_in(root, |config| {
            config.onboarding = self.clone();
            Ok(())
        })?;
        Ok(())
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
    fn a_damaged_config_does_not_block_the_introduction() {
        let root = temp_root();
        std::fs::write(config_file::path(&root), "not toml = [").unwrap();
        assert_eq!(OnboardingRecord::load_from(&root), None);
        std::fs::remove_dir_all(root).unwrap();
    }
}
