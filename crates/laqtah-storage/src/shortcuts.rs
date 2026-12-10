//! Persisted global save keys.
//!
//! The list lives in `shortcuts.json`. The older single-key `shortcut.json` is still mirrored
//! with the primary trigger so a reader from the previous contract keeps working, and it is the
//! migration source for a list that was never saved.

use crate::storage;
use anyhow::{Context, Result, bail};
use laqtah_contract::{CONTRACT_VERSION, MAX_SAVE_SHORTCUTS, SaveShortcut};
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
#[cfg(windows)]
use std::os::windows::io::AsRawHandle;
use std::{
    fs::{File, OpenOptions},
    path::Path,
    time::{Duration, Instant},
};
#[cfg(windows)]
use windows::Win32::Foundation::{ERROR_LOCK_VIOLATION, HANDLE};
#[cfg(windows)]
use windows::Win32::Storage::FileSystem::{
    LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx,
};
#[cfg(windows)]
use windows::Win32::System::IO::OVERLAPPED;

/// The list file.
pub const FILE: &str = "shortcuts.json";
/// The previous single-trigger file. Kept in sync with the primary entry.
pub const LEGACY_FILE: &str = "shortcut.json";

/// The complete persisted shortcut configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredShortcuts {
    #[serde(default)]
    pub contract_version: u32,
    /// Configured keys, primary first.
    #[serde(default)]
    pub shortcuts: Vec<SaveShortcut>,
    /// True after the person cleared every key. An absent file is not disabled: it is a fresh
    /// installation that still shows the default suggested key.
    #[serde(default)]
    pub disabled: bool,
}

impl StoredShortcuts {
    /// Reads the list from the shared configuration folder, migrating the older string file.
    pub fn load() -> Result<Self> {
        Self::load_from(&storage::config_dir()?)
    }

    /// Migration entry point used by the controller at startup.
    pub fn migrate() -> Result<()> {
        Self::migrate_from(&storage::config_dir()?)
    }

    /// Reads the list without touching the disk.
    pub fn load_from(root: &Path) -> Result<Self> {
        let path = root.join(FILE);
        if path.exists() {
            let mut stored = storage::read_json::<Self>(&path)?;
            if stored.contract_version > CONTRACT_VERSION {
                bail!("These save keys belong to a newer Laqtah version; they were not opened");
            }
            stored.normalize();
            return Ok(stored);
        }
        Ok(Self::from_legacy(root))
    }

    /// Writes the list and mirrors the primary trigger into the older file.
    pub fn save(&self) -> Result<()> {
        self.save_to(&storage::config_dir()?)
    }

    /// Edit under a cross-process lock, then persist the result atomically.
    pub fn update(change: impl FnOnce(&mut Self) -> Result<()>) -> Result<Self> {
        let root = storage::config_dir()?;
        std::fs::create_dir_all(&root)?;
        let mut options = OpenOptions::new();
        options.create(true).truncate(false).read(true).write(true);
        #[cfg(unix)]
        {
            options.mode(0o600);
        }
        let lock = options.open(root.join("shortcuts.lock"))?;
        let deadline = Instant::now() + Duration::from_secs(2);
        while !try_lock(&lock).context("Save keys are busy; try the change again")? {
            if Instant::now() >= deadline {
                bail!("Save keys are busy; try the change again");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut stored = Self::load_from(&root)?;
        change(&mut stored)?;
        stored.contract_version = CONTRACT_VERSION;
        stored.save_to(&root)?;
        Ok(stored)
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

    fn from_legacy(root: &Path) -> Self {
        match storage::read_json::<Option<String>>(&root.join(LEGACY_FILE)) {
            Ok(Some(trigger)) if !trigger.trim().is_empty() => Self {
                contract_version: CONTRACT_VERSION,
                shortcuts: vec![SaveShortcut::new(trigger.trim(), None)],
                disabled: false,
            },
            Ok(Some(_)) | Ok(None) => {
                Self { contract_version: CONTRACT_VERSION, shortcuts: Vec::new(), disabled: true }
            }
            // No legacy file: a fresh installation that still offers the default key.
            Err(_) => Self::default(),
        }
    }

    fn save_to(&self, root: &Path) -> Result<()> {
        std::fs::create_dir_all(root)?;
        let mut stored = self.clone();
        stored.normalize();
        stored.contract_version = CONTRACT_VERSION;
        storage::write_json(&root.join(FILE), &stored)?;
        let primary =
            stored.shortcuts.iter().find(|shortcut| shortcut.is_primary()).map(|s| &s.trigger);
        storage::write_json(&root.join(LEGACY_FILE), &primary)?;
        Ok(())
    }

    fn migrate_from(root: &Path) -> Result<()> {
        if !root.join(FILE).exists() && root.join(LEGACY_FILE).exists() {
            Self::from_legacy(root).save_to(root)?;
        }
        Ok(())
    }
}

#[cfg(unix)]
fn try_lock(file: &File) -> std::io::Result<bool> {
    // SAFETY: flock receives a live descriptor; closing the file releases this lock.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(true);
    }
    let error = std::io::Error::last_os_error();
    if error.kind() == std::io::ErrorKind::WouldBlock { Ok(false) } else { Err(error) }
}

#[cfg(windows)]
fn try_lock(file: &File) -> std::io::Result<bool> {
    let mut overlapped = OVERLAPPED::default();
    let flags = LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY;
    match unsafe { LockFileEx(HANDLE(file.as_raw_handle()), flags, None, 1, 0, &mut overlapped) } {
        Ok(()) => Ok(true),
        Err(error) => {
            let code = error.code().0 as u32 & 0xffff;
            if code == ERROR_LOCK_VIOLATION.0 {
                Ok(false)
            } else {
                Err(std::io::Error::from_raw_os_error(code as i32))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> std::path::PathBuf {
        std::env::temp_dir().join(storage::new_clip_id())
    }

    #[test]
    fn the_old_single_trigger_migrates_to_one_full_buffer_key() {
        let root = root();
        storage::write_json(&root.join(LEGACY_FILE), &Some("CTRL+SHIFT+F8")).unwrap();
        let stored = StoredShortcuts::load_from(&root).unwrap();
        assert!(!stored.disabled);
        assert_eq!(stored.shortcuts, vec![SaveShortcut::new("CTRL+SHIFT+F8", None)]);

        StoredShortcuts::migrate_from(&root).unwrap();
        assert!(root.join(FILE).exists());
        let reloaded = StoredShortcuts::load_from(&root).unwrap();
        assert_eq!(reloaded.shortcuts, stored.shortcuts);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_old_disabled_marker_migrates_to_an_empty_disabled_list() {
        let root = root();
        storage::write_json(&root.join(LEGACY_FILE), &Option::<String>::None).unwrap();
        let stored = StoredShortcuts::load_from(&root).unwrap();
        assert!(stored.disabled);
        assert!(stored.shortcuts.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_fresh_installation_is_not_disabled_and_has_no_saved_list() {
        let root = root();
        let stored = StoredShortcuts::load_from(&root).unwrap();
        assert!(!stored.disabled);
        assert!(stored.shortcuts.is_empty());
        assert!(!root.join(FILE).exists());
    }

    #[test]
    fn a_list_round_trips_and_mirrors_its_primary_trigger_for_old_readers() {
        let root = root();
        let mut stored = StoredShortcuts::default();
        stored.bind(SaveShortcut::new("CTRL+SHIFT+F9", Some(60))).unwrap();
        stored.bind(SaveShortcut::new("CTRL+SHIFT+F8", None)).unwrap();
        stored.save_to(&root).unwrap();
        let legacy: Option<String> = storage::read_json(&root.join(LEGACY_FILE)).unwrap();
        assert_eq!(legacy.as_deref(), Some("CTRL+SHIFT+F8"));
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
