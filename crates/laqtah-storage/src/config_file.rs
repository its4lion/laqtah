//! User preferences stored in one TOML file (`config.toml`) in the app config directory.
//!
//! Library data (catalog, editor edits, covers) stays inside the library root. Runtime state
//! (active capture, resume flag, updater timestamps) lives in `state.json` under the state dir.

use crate::appearance::AppearancePreferences;
use crate::editor_layout::EditorLayoutPreferences;
use crate::onboarding::OnboardingRecord;
use crate::storage;
use anyhow::{Context, Result};
use laqtah_contract::{
    AudioVolume, CaptureMode, DEFAULT_TRASH_RETENTION_DAYS, Quality, ReplayStorage, SaveShortcut,
    UpdateChannel, VideoCodec, VideoEncoder,
};
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::{
    fs::OpenOptions,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

/// The one user-preference config file.
pub const FILE: &str = "config.toml";

/// Capture defaults for future recordings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CapturePreferences {
    pub target_id: String,
    pub mode: CaptureMode,
    pub quality: Quality,
    pub codec: VideoCodec,
    pub encoder: VideoEncoder,
    pub replay_seconds: u32,
    pub replay_storage: ReplayStorage,
    pub video_bitrate_kbps: u32,
    pub audio_bitrate_kbps: u32,
    pub audio_source_ids: Vec<String>,
    pub audio_mix_first: bool,
    pub audio_volumes: Vec<AudioVolume>,
    pub mic_mono: bool,
    pub auto_record: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub save_seconds: Option<u32>,
    pub save_sound: bool,
    pub autostart: bool,
    pub keep_gb: u32,
    pub trash_retention_days: u32,
}

impl Default for CapturePreferences {
    fn default() -> Self {
        let capture = laqtah_contract::CaptureSettings::default();
        Self {
            target_id: capture.target_id,
            mode: capture.mode,
            quality: capture.quality,
            codec: capture.codec,
            encoder: capture.encoder,
            replay_seconds: capture.replay_seconds,
            replay_storage: capture.replay_storage,
            video_bitrate_kbps: capture.video_bitrate_kbps,
            audio_bitrate_kbps: capture.audio_bitrate_kbps,
            audio_source_ids: capture.audio_source_ids,
            audio_mix_first: capture.audio_mix_first,
            audio_volumes: capture.audio_volumes,
            mic_mono: capture.mic_mono,
            auto_record: false,
            save_seconds: None,
            save_sound: true,
            autostart: false,
            keep_gb: 0,
            trash_retention_days: DEFAULT_TRASH_RETENTION_DAYS,
        }
    }
}

/// The user-selected library root. Empty uses the platform default (`~/Videos/Laqtah`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LibraryPreferences {
    pub root: String,
}

/// One user-bound save key in the config file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShortcutPreference {
    pub trigger: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seconds: Option<u32>,
}

impl From<&SaveShortcut> for ShortcutPreference {
    fn from(shortcut: &SaveShortcut) -> Self {
        Self { trigger: shortcut.trigger.clone(), seconds: shortcut.seconds }
    }
}

impl From<&ShortcutPreference> for SaveShortcut {
    fn from(shortcut: &ShortcutPreference) -> Self {
        Self { trigger: shortcut.trigger.clone(), seconds: shortcut.seconds }
    }
}

/// Save-key preferences.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShortcutsPreferences {
    pub disabled: bool,
    pub keys: Vec<ShortcutPreference>,
}

/// Notify-only updater user choices. Feed URLs and update verification live in code.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UpdaterPreferences {
    pub channel: UpdateChannel,
    pub enabled: bool,
}

/// The complete user config file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FileConfig {
    pub capture: CapturePreferences,
    pub library: LibraryPreferences,
    pub shortcuts: ShortcutsPreferences,
    pub appearance: AppearancePreferences,
    pub editor_layout: EditorLayoutPreferences,
    pub updater: UpdaterPreferences,
    pub onboarding: OnboardingRecord,
}

/// The config path under an explicit config directory.
pub fn path(root: &Path) -> PathBuf {
    root.join(FILE)
}

/// Reads `config.toml` from an explicit config directory. A missing file returns defaults.
pub fn load_from(root: &Path) -> Result<FileConfig> {
    let path = path(root);
    if !path.is_file() {
        return Ok(FileConfig::default());
    }
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("Read {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("Invalid TOML in {}", path.display()))
}

/// Reads the app config file, or defaults when it does not exist or is unreadable.
pub fn load() -> Result<FileConfig> {
    load_from(&storage::config_dir()?)
}

/// Writes the config file under an explicit config directory atomically.
pub fn save_to(config: &FileConfig, root: &Path) -> Result<()> {
    let text = toml::to_string_pretty(config).context("Serialize config")?;
    write_text_atomic(&path(root), &text)
}

/// Applies one locked read-modify-write transaction to the app config file.
pub fn update<R>(change: impl FnOnce(&mut FileConfig) -> Result<R>) -> Result<(FileConfig, R)> {
    update_in(&storage::config_dir()?, change)
}

/// Applies one locked read-modify-write transaction under an explicit config directory.
pub fn update_in<R>(
    root: &Path,
    change: impl FnOnce(&mut FileConfig) -> Result<R>,
) -> Result<(FileConfig, R)> {
    storage::with_lock(
        &root.join("config.lock"),
        Duration::from_secs(2),
        "Config is busy; try the change again",
        || {
            let mut config = load_from(root)?;
            let result = change(&mut config)?;
            save_to(&config, root)?;
            Ok((config, result))
        },
    )
}

fn write_text_atomic(path: &Path, text: &str) -> Result<()> {
    let parent = path.parent().context("Config path has no parent")?;
    std::fs::create_dir_all(parent)?;
    let temp = parent.join(format!(
        ".{}.{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy(),
        storage::new_clip_id()
    ));
    let result = (|| -> Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::onboarding::OnboardingRecord;
    use laqtah_contract::UpdateChannel;

    #[test]
    fn missing_file_is_all_defaults() {
        let root = std::env::temp_dir().join(storage::new_clip_id());
        let config = load_from(&root).unwrap();
        assert_eq!(config, FileConfig::default());
        assert_eq!(config.updater.channel, UpdateChannel::Stable);
        assert!(!config.updater.enabled);
        assert!(!config.shortcuts.disabled);
        assert!(config.shortcuts.keys.is_empty());
        assert_eq!(config.capture.trash_retention_days, DEFAULT_TRASH_RETENTION_DAYS);
        assert_eq!(config.capture.trash_retention_days, 7);
    }

    #[test]
    fn config_round_trips_as_one_toml_file() {
        let root = std::env::temp_dir().join(storage::new_clip_id());
        let mut config = FileConfig::default();
        config.capture.target_id = "HDMI-A-1".into();
        config.capture.audio_source_ids = vec!["default_input".into()];
        config.capture.save_seconds = Some(30);
        config.capture.trash_retention_days = 14;
        config.library.root = "/tmp/Laqtah".into();
        config.shortcuts.keys = vec![
            ShortcutPreference { trigger: "Super+F10".into(), seconds: None },
            ShortcutPreference { trigger: "Alt+F9".into(), seconds: Some(45) },
        ];
        config.updater.channel = UpdateChannel::Dev;
        config.updater.enabled = true;
        config.appearance.theme = crate::appearance::ThemeChoice::Neutral;
        config.editor_layout.assets_width = 400.0;
        config.editor_layout.timeline_height = 340.0;
        config.onboarding = OnboardingRecord { completed: true, ..Default::default() };
        save_to(&config, &root).unwrap();
        let raw = std::fs::read_to_string(path(&root)).unwrap();
        assert!(raw.contains("[capture]"));
        assert!(raw.contains("[shortcuts]"));
        assert!(raw.contains("[updater]"));
        assert!(!raw.contains("feed_url"));
        assert_eq!(load_from(&root).unwrap(), config);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn damaged_toml_is_an_error() {
        let root = std::env::temp_dir().join(storage::new_clip_id());
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(path(&root), "capture = [").unwrap();
        assert!(load_from(&root).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn locked_updates_preserve_other_sections() {
        let root = std::env::temp_dir().join(storage::new_clip_id());
        update_in(&root, |config| {
            config.library.root = "/tmp/library".into();
            Ok(())
        })
        .unwrap();
        update_in(&root, |config| {
            config.updater.enabled = true;
            Ok(())
        })
        .unwrap();
        let config = load_from(&root).unwrap();
        assert_eq!(config.library.root, "/tmp/library");
        assert!(config.updater.enabled);
        std::fs::remove_dir_all(root).unwrap();
    }
}
