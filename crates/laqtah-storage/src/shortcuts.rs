//! Persisted global save keys.
//!
//! The list lives under `[shortcuts]` in `config.toml`.

use crate::config_file::{self, ShortcutsPreferences};
use anyhow::{Result, bail};
use laqtah_contract::{MAX_SAVE_SHORTCUTS, SaveShortcut};
use std::path::Path;

/// The complete persisted shortcut configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoredShortcuts {
    /// Configured keys, primary first.
    pub shortcuts: Vec<SaveShortcut>,
    /// True after the person cleared every key. An absent file is not disabled: it is a fresh
    /// installation that still shows the default suggested key.
    pub disabled: bool,
}

impl StoredShortcuts {
    /// Reads the list from `config.toml`.
    pub fn load() -> Result<Self> {
        Self::load_from(&crate::storage::config_dir()?)
    }

    /// Reads the list without touching the disk.
    pub fn load_from(root: &Path) -> Result<Self> {
        let config = config_file::load_from(root)?;
        let mut stored = Self::from_preferences(&config.shortcuts);
        stored.normalize();
        Ok(stored)
    }

    /// Writes the list to `config.toml`.
    pub fn save(&self) -> Result<()> {
        self.save_to(&crate::storage::config_dir()?)
    }

    /// Edit under the config lock, then persist the result atomically.
    pub fn update(change: impl FnOnce(&mut Self) -> Result<()>) -> Result<Self> {
        let (_, stored) = config_file::update(|config| {
            let mut stored = Self::from_preferences(&config.shortcuts);
            stored.normalize();
            change(&mut stored)?;
            config.shortcuts = stored.to_preferences();
            Ok(stored)
        })?;
        Ok(stored)
    }

    fn from_preferences(preferences: &ShortcutsPreferences) -> Self {
        Self {
            shortcuts: preferences.keys.iter().map(SaveShortcut::from).collect(),
            disabled: preferences.disabled,
        }
    }

    fn to_preferences(&self) -> ShortcutsPreferences {
        let mut normalized = self.clone();
        normalized.normalize();
        ShortcutsPreferences {
            disabled: normalized.disabled,
            keys: normalized.shortcuts.iter().map(config_file::ShortcutPreference::from).collect(),
        }
    }

    /// The list the desktop should currently listen for. A disabled store is empty.
    pub fn active(&self) -> Vec<SaveShortcut> {
        if self.disabled { Vec::new() } else { self.shortcuts.clone() }
    }

    /// Adds or updates one key.
    ///
    /// `seconds: None` replaces the primary full-buffer entry. A numbered key updates the entry
    /// with the same trigger, or appends a new one. Triggers are unique without regard to case.
    pub fn bind(&mut self, binding: SaveShortcut) -> Result<()> {
        binding.validate().map_err(anyhow::Error::msg)?;
        let mut binding = binding;
        binding.trigger = binding.trigger.trim().to_owned();

        if binding.is_primary() {
            if self
                .shortcuts
                .iter()
                .any(|shortcut| !shortcut.is_primary() && shortcut.same_trigger(&binding.trigger))
            {
                bail!("{} is already used by a clip key", binding.trigger);
            }
            self.shortcuts.retain(|shortcut| {
                !shortcut.is_primary() && !shortcut.same_trigger(&binding.trigger)
            });
            self.shortcuts.insert(0, binding);
            self.disabled = false;
            self.normalize();
            return Ok(());
        }

        if self
            .shortcuts
            .iter()
            .any(|shortcut| shortcut.is_primary() && shortcut.same_trigger(&binding.trigger))
        {
            bail!("{} is already the primary full-buffer key", binding.trigger);
        }
        if let Some(existing) =
            self.shortcuts.iter_mut().find(|shortcut| shortcut.same_trigger(&binding.trigger))
        {
            existing.seconds = binding.seconds;
        } else {
            if self.shortcuts.len() >= MAX_SAVE_SHORTCUTS {
                bail!(
                    "Laqtah supports at most {MAX_SAVE_SHORTCUTS} save keys; remove one before adding another"
                );
            }
            self.shortcuts.push(binding);
        }
        self.disabled = false;
        self.normalize();
        Ok(())
    }

    /// Removes one key by trigger. Removing the last key leaves the configuration disabled.
    pub fn remove(&mut self, trigger: &str) {
        self.shortcuts.retain(|shortcut| !shortcut.same_trigger(trigger));
        if self.shortcuts.is_empty() {
            self.disabled = true;
        }
        self.normalize();
    }

    /// Removes every key.
    pub fn clear(&mut self) {
        self.shortcuts.clear();
        self.disabled = true;
    }

    /// Replaces the persisted list after the desktop assigned its own key names.
    pub fn replace(&mut self, shortcuts: Vec<SaveShortcut>) {
        self.shortcuts = shortcuts;
        self.normalize();
        self.disabled = self.shortcuts.is_empty();
    }

    /// Moves a primary entry first, drops empty entries and collapses duplicate triggers.
    fn normalize(&mut self) {
        self.shortcuts.retain(|shortcut| !shortcut.trigger.trim().is_empty());
        self.shortcuts.sort_by_key(|shortcut| !shortcut.is_primary());
        let mut seen_primary = false;
        self.shortcuts.retain(|shortcut| {
            if shortcut.is_primary() {
                if seen_primary {
                    return false;
                }
                seen_primary = true;
            }
            true
        });
        let mut seen = Vec::new();
        self.shortcuts.retain(|shortcut| {
            let trigger = shortcut.trigger.trim().to_ascii_lowercase();
            if seen.contains(&trigger) {
                return false;
            }
            seen.push(trigger);
            true
        });
    }

    fn save_to(&self, root: &Path) -> Result<()> {
        let preferences = self.to_preferences();
        config_file::update_in(root, |config| {
            config.shortcuts = preferences.clone();
            Ok(())
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage;

    fn root() -> std::path::PathBuf {
        std::env::temp_dir().join(storage::new_clip_id())
    }

    #[test]
    fn a_fresh_installation_is_not_disabled_and_has_no_saved_list() {
        let root = root();
        let stored = StoredShortcuts::load_from(&root).unwrap();
        assert!(!stored.disabled);
        assert!(stored.shortcuts.is_empty());
        assert!(!crate::config_file::path(&root).exists());
    }

    #[test]
    fn a_list_round_trips() {
        let root = root();
        let mut stored = StoredShortcuts::default();
        stored.bind(SaveShortcut::new("CTRL+SHIFT+F9", Some(60))).unwrap();
        stored.bind(SaveShortcut::new("CTRL+SHIFT+F8", None)).unwrap();
        stored.save_to(&root).unwrap();
        let reloaded = StoredShortcuts::load_from(&root).unwrap();
        assert_eq!(
            reloaded.shortcuts,
            vec![
                SaveShortcut::new("CTRL+SHIFT+F8", None),
                SaveShortcut::new("CTRL+SHIFT+F9", Some(60)),
            ]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_new_primary_replaces_the_old_one_and_an_extra_update_keeps_one_row() {
        let mut stored = StoredShortcuts::default();
        stored.bind(SaveShortcut::new("CTRL+SHIFT+F8", None)).unwrap();
        stored.bind(SaveShortcut::new("CTRL+SHIFT+F9", Some(30))).unwrap();
        stored.bind(SaveShortcut::new("CTRL+SHIFT+F10", None)).unwrap();
        assert_eq!(
            stored.shortcuts,
            vec![
                SaveShortcut::new("CTRL+SHIFT+F10", None),
                SaveShortcut::new("CTRL+SHIFT+F9", Some(30)),
            ]
        );
        stored.bind(SaveShortcut::new("ctrl+shift+f9", Some(120))).unwrap();
        assert_eq!(stored.shortcuts[1].seconds, Some(120));
        assert_eq!(stored.shortcuts.len(), 2);
    }

    #[test]
    fn the_eighth_key_is_accepted_and_the_ninth_is_refused() {
        let mut stored = StoredShortcuts::default();
        stored.bind(SaveShortcut::new("CTRL+SHIFT+F8", None)).unwrap();
        for number in 1..MAX_SAVE_SHORTCUTS {
            stored.bind(SaveShortcut::new(format!("CTRL+SHIFT+F{number}"), Some(30))).unwrap();
        }
        assert_eq!(stored.shortcuts.len(), MAX_SAVE_SHORTCUTS);
        let refused = stored.bind(SaveShortcut::new("CTRL+SHIFT+F12", Some(30)));
        assert!(refused.unwrap_err().to_string().contains("at most"));
    }

    #[test]
    fn a_disabled_store_registers_nothing_and_an_enabled_store_keeps_the_primary_first() {
        let mut stored = StoredShortcuts::default();
        stored.bind(SaveShortcut::new("CTRL+SHIFT+F9", Some(30))).unwrap();
        stored.bind(SaveShortcut::new("CTRL+SHIFT+F8", None)).unwrap();
        assert_eq!(
            stored.active(),
            vec![
                SaveShortcut::new("CTRL+SHIFT+F8", None),
                SaveShortcut::new("CTRL+SHIFT+F9", Some(30)),
            ]
        );
        stored.clear();
        assert!(stored.active().is_empty());
    }

    #[test]
    fn a_key_cannot_be_reused_by_both_the_primary_and_a_clip_row() {
        let mut stored = StoredShortcuts::default();
        stored.bind(SaveShortcut::new("CTRL+SHIFT+F8", None)).unwrap();
        let duplicate = stored.bind(SaveShortcut::new("ctrl+shift+f8", Some(30)));
        assert!(duplicate.unwrap_err().to_string().contains("primary"));
        stored.bind(SaveShortcut::new("CTRL+SHIFT+F9", Some(30))).unwrap();
        let duplicate = stored.bind(SaveShortcut::new("ctrl+shift+f9", None));
        assert!(duplicate.unwrap_err().to_string().contains("clip key"));
        assert_eq!(stored.shortcuts.len(), 2);
    }

    #[test]
    fn removing_the_last_key_disables_the_configuration_and_clear_does_the_same() {
        let mut stored = StoredShortcuts::default();
        stored.bind(SaveShortcut::new("CTRL+SHIFT+F8", None)).unwrap();
        stored.remove("ctrl+shift+f8");
        assert!(stored.disabled);
        assert!(stored.shortcuts.is_empty());

        stored.bind(SaveShortcut::new("CTRL+SHIFT+F8", None)).unwrap();
        assert!(!stored.disabled);
        stored.clear();
        assert!(stored.disabled);
        assert!(stored.shortcuts.is_empty());
    }
}
