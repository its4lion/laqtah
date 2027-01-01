//! Shared next-session defaults in `config.toml`.
//! Field-wise transactions prevent one control surface overwriting unrelated changes.

use crate::{config_file, state, storage};
use anyhow::Result;
use config_file::{CapturePreferences, FileConfig};
use laqtah_contract::{
    AudioVolume, CaptureMode, CaptureSettings, DEFAULT_TRASH_RETENTION_DAYS, Quality,
    ReplayStorage, UpdateChannel, VideoCodec, VideoEncoder,
};

/// The public update feed. It lives on the one-commit `dev-notes` branch and carries both
/// release channels; automatic checks stay off until the person enables them.
pub const DEFAULT_FEED_URL: &str =
    "https://raw.githubusercontent.com/its4lion/laqtah/dev-notes/release.json";

/// Notify-only update preferences and the last observed update state.
///
/// Only `channel` and `enabled` are stored in `config.toml`. `feed_url` is built in and the
/// check/skip timestamps are internal state in the state directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdaterSettings {
    pub feed_url: String,
    pub channel: UpdateChannel,
    pub enabled: bool,
    pub last_check_unix: Option<u64>,
    pub skipped_version: Option<String>,
}

impl Default for UpdaterSettings {
    fn default() -> Self {
        Self {
            feed_url: DEFAULT_FEED_URL.to_owned(),
            channel: UpdateChannel::Stable,
            enabled: false,
            last_check_unix: None,
            skipped_version: None,
        }
    }
}

/// Capture defaults and update preferences used by the controller and interface.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredSettings {
    pub target_id: String,
    pub mode: CaptureMode,
    pub quality: Option<Quality>,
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
    pub save_seconds: Option<u32>,
    pub save_sound: bool,
    pub autostart: bool,
    pub keep_gb: u32,
    pub trash_retention_days: u32,
    pub updater: UpdaterSettings,
}

impl Default for StoredSettings {
    fn default() -> Self {
        let capture = CaptureSettings::default();
        Self {
            target_id: capture.target_id,
            mode: capture.mode,
            quality: Some(capture.quality),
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
            updater: UpdaterSettings::default(),
        }
    }
}

impl StoredSettings {
    fn from_file(config: &FileConfig, runtime: &state::RuntimeState) -> Self {
        let capture = &config.capture;
        Self {
            target_id: capture.target_id.clone(),
            mode: capture.mode,
            quality: Some(capture.quality),
            codec: capture.codec,
            encoder: capture.encoder,
            replay_seconds: capture.replay_seconds,
            replay_storage: capture.replay_storage,
            video_bitrate_kbps: capture.video_bitrate_kbps,
            audio_bitrate_kbps: capture.audio_bitrate_kbps,
            audio_source_ids: capture.audio_source_ids.clone(),
            audio_mix_first: capture.audio_mix_first,
            audio_volumes: capture.audio_volumes.clone(),
            mic_mono: capture.mic_mono,
            auto_record: capture.auto_record,
            save_seconds: capture.save_seconds,
            save_sound: capture.save_sound,
            autostart: capture.autostart,
            keep_gb: capture.keep_gb,
            trash_retention_days: capture.trash_retention_days,
            updater: UpdaterSettings {
                feed_url: DEFAULT_FEED_URL.to_owned(),
                channel: config.updater.channel,
                enabled: config.updater.enabled,
                last_check_unix: runtime.last_check_unix,
                skipped_version: runtime.skipped_version.clone(),
            },
        }
    }

    fn apply_to_file(&self, config: &mut FileConfig) {
        config.capture = CapturePreferences {
            target_id: self.target_id.clone(),
            mode: self.mode,
            quality: self.quality.unwrap_or_else(|| CaptureSettings::default().quality),
            codec: self.codec,
            encoder: self.encoder,
            replay_seconds: self.replay_seconds,
            replay_storage: self.replay_storage,
            video_bitrate_kbps: self.video_bitrate_kbps,
            audio_bitrate_kbps: self.audio_bitrate_kbps,
            audio_source_ids: self.audio_source_ids.clone(),
            audio_mix_first: self.audio_mix_first,
            audio_volumes: self.audio_volumes.clone(),
            mic_mono: self.mic_mono,
            auto_record: self.auto_record,
            save_seconds: self.save_seconds,
            save_sound: self.save_sound,
            autostart: self.autostart,
            keep_gb: self.keep_gb,
            trash_retention_days: self.trash_retention_days,
        };
        config.updater.channel = self.updater.channel;
        config.updater.enabled = self.updater.enabled;
    }

    /// Reads the stored defaults from `config.toml` plus internal runtime state.
    pub fn load() -> Option<Self> {
        let config = config_file::load().ok()?;
        Some(Self::from_file(&config, &state::load()))
    }

    /// Writes the capture/updater preferences to `config.toml` atomically.
    pub fn save(&self) {
        if let Err(error) = config_file::update(|config| {
            self.apply_to_file(config);
            Ok(())
        }) {
            eprintln!("The settings were not saved: {error:#}");
        }
    }

    /// Edit the latest config snapshot under a lock, then persist it atomically.
    pub fn update(change: impl FnOnce(&mut Self)) -> Result<Self> {
        Self::update_in(&storage::config_dir()?, &Self::default(), change)
    }

    fn update_in(
        root: &std::path::Path,
        initial: &Self,
        change: impl FnOnce(&mut Self),
    ) -> Result<Self> {
        let existed = config_file::path(root).is_file();
        let runtime = state::load();
        let (config, ()) = config_file::update_in(root, |config| {
            let mut stored =
                if existed { Self::from_file(config, &runtime) } else { initial.clone() };
            change(&mut stored);
            stored.apply_to_file(config);
            Ok(())
        })?;
        Ok(Self::from_file(&config, &runtime))
    }

    /// Merge only fields the caller actually changed since its last observed snapshot.
    pub fn merge_changes(&self, before: &Self) -> Result<Self> {
        Self::update_in(&storage::config_dir()?, before, |latest| self.merge_into(before, latest))
    }

    fn merge_into(&self, before: &Self, latest: &mut Self) {
        macro_rules! changed {
            ($($field:ident),+ $(,)?) => {$(
                if self.$field != before.$field {
                    latest.$field.clone_from(&self.$field);
                }
            )+};
        }
        changed!(
            target_id,
            mode,
            quality,
            codec,
            encoder,
            replay_seconds,
            replay_storage,
            video_bitrate_kbps,
            audio_bitrate_kbps,
            audio_source_ids,
            audio_mix_first,
            audio_volumes,
            mic_mono,
            auto_record,
            save_seconds,
            save_sound,
            autostart,
            keep_gb,
            trash_retention_days,
            updater
        );
    }

    /// Builds the capture settings this stored default describes.
    pub fn capture(&self) -> CaptureSettings {
        CaptureSettings {
            target_id: self.target_id.clone(),
            mode: self.mode,
            quality: self.quality.unwrap_or_else(|| CaptureSettings::default().quality),
            codec: self.codec,
            encoder: self.encoder,
            replay_seconds: self.replay_seconds,
            replay_storage: self.replay_storage,
            video_bitrate_kbps: self.video_bitrate_kbps,
            audio_bitrate_kbps: self.audio_bitrate_kbps,
            audio_source_ids: self.audio_source_ids.clone(),
            audio_mix_first: self.audio_mix_first,
            audio_volumes: self.audio_volumes.clone(),
            mic_mono: self.mic_mono,
            restore_portal_session: true,
            ..Default::default()
        }
    }

    /// The stored capture level for one source, or 100 when it was never changed.
    pub fn audio_volume(&self, id: &str) -> u8 {
        self.audio_volumes.iter().find(|volume| volume.id == id).map_or(100, |v| v.percent)
    }

    /// Stores the capture level for one source, clamped to the interface range.
    pub fn set_audio_volume(&mut self, id: &str, percent: u8) {
        let percent = percent.min(AudioVolume::MAX_PERCENT);
        if let Some(volume) = self.audio_volumes.iter_mut().find(|volume| volume.id == id) {
            volume.percent = percent;
        } else {
            self.audio_volumes.push(AudioVolume { id: id.to_string(), percent });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stale_window_does_not_undo_a_tray_toggle() {
        let before = StoredSettings::default();
        let desired = StoredSettings { replay_seconds: 60, ..before.clone() };
        let mut latest = StoredSettings { auto_record: true, ..before.clone() };
        desired.merge_into(&before, &mut latest);
        assert!(latest.auto_record);
        assert_eq!(latest.replay_seconds, 60);
    }

    #[test]
    fn shared_defaults_do_not_reuse_a_game_name_or_select_extra_audio() {
        let capture = StoredSettings::default().capture();
        assert!(capture.game_name.is_none());
        assert!(capture.audio_source_ids.is_empty());
        assert!(!capture.audio_mix_first);
        assert!(capture.audio_volumes.is_empty());
        assert_eq!(capture.audio_volume("default_input"), 100);
    }

    #[test]
    fn audio_bitrate_round_trips_and_merges_in_config_toml() {
        let root = std::env::temp_dir().join(crate::storage::new_clip_id());
        let before = StoredSettings::default();
        assert_eq!(before.audio_bitrate_kbps, 160);
        let desired = StoredSettings { audio_bitrate_kbps: 192, ..before.clone() };
        let mut latest = StoredSettings { auto_record: true, ..before.clone() };
        desired.merge_into(&before, &mut latest);
        assert!(latest.auto_record);
        assert_eq!(latest.audio_bitrate_kbps, 192);
        let saved = StoredSettings::update_in(&root, &before, |settings| {
            settings.audio_bitrate_kbps = 256;
            settings.auto_record = true;
        })
        .unwrap();
        assert_eq!(saved.audio_bitrate_kbps, 256);
        assert!(saved.auto_record);
        let config = config_file::load_from(&root).unwrap();
        assert_eq!(config.capture.audio_bitrate_kbps, 256);
        let merged =
            StoredSettings::update_in(&root, &before, |latest| desired.merge_into(&before, latest))
                .unwrap();
        assert_eq!(merged.audio_bitrate_kbps, 192);
        assert!(merged.auto_record);
        assert_eq!(merged.capture().audio_bitrate_kbps, 192);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn trash_retention_defaults_to_seven_days_and_round_trips_in_config_toml() {
        let root = std::env::temp_dir().join(crate::storage::new_clip_id());
        let before = StoredSettings::default();
        assert_eq!(before.trash_retention_days, 7);
        let desired = StoredSettings { trash_retention_days: 30, ..before.clone() };
        let mut latest = StoredSettings { auto_record: true, ..before.clone() };
        desired.merge_into(&before, &mut latest);
        assert!(latest.auto_record);
        assert_eq!(latest.trash_retention_days, 30);

        let saved = StoredSettings::update_in(&root, &before, |settings| {
            settings.trash_retention_days = 14;
        })
        .unwrap();
        assert_eq!(saved.trash_retention_days, 14);
        let config = config_file::load_from(&root).unwrap();
        assert_eq!(config.capture.trash_retention_days, 14);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn audio_volumes_merge_without_undoing_other_changes() {
        let before = StoredSettings::default();
        let mut desired = before.clone();
        desired.set_audio_volume("app:Game", 120);
        let mut latest = StoredSettings { auto_record: true, ..before.clone() };
        desired.merge_into(&before, &mut latest);
        assert!(latest.auto_record);
        assert_eq!(latest.audio_volume("app:Game"), 120);
        assert_eq!(latest.capture().audio_volume("app:Game"), 120);
    }

    #[test]
    fn codec_and_encoder_merge_without_undoing_other_changes() {
        let before = StoredSettings::default();
        let mut desired = before.clone();
        desired.codec = VideoCodec::Av1;
        let mut latest =
            StoredSettings { codec: VideoCodec::Hevc, auto_record: true, ..before.clone() };
        desired.merge_into(&before, &mut latest);
        assert!(latest.auto_record);
        assert_eq!(latest.codec, VideoCodec::Av1);
        assert_eq!(latest.encoder, VideoEncoder::Gpu);
    }

    #[test]
    fn transactions_merge_independent_changes_in_config_toml() {
        let root = std::env::temp_dir().join(crate::storage::new_clip_id());
        let before = StoredSettings::default();
        let stale = StoredSettings { replay_seconds: 60, ..before.clone() };
        let latest =
            StoredSettings::update_in(&root, &before, |settings| settings.auto_record = true)
                .unwrap();
        assert!(latest.auto_record);
        let merged =
            StoredSettings::update_in(&root, &before, |latest| stale.merge_into(&before, latest))
                .unwrap();
        assert!(merged.auto_record);
        assert_eq!(merged.replay_seconds, 60);
        let config = config_file::load_from(&root).unwrap();
        assert!(config.capture.auto_record);
        assert_eq!(config.capture.replay_seconds, 60);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn save_sound_and_autostart_round_trip_through_config_toml() {
        let root = std::env::temp_dir().join(crate::storage::new_clip_id());
        StoredSettings::update_in(&root, &StoredSettings::default(), |stored| {
            stored.save_sound = false;
            stored.autostart = true;
        })
        .unwrap();
        let config = config_file::load_from(&root).unwrap();
        assert!(!config.capture.save_sound);
        assert!(config.capture.autostart);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn updater_preferences_are_user_config_while_feed_url_is_built_in() {
        let root = std::env::temp_dir().join(crate::storage::new_clip_id());
        let updated = StoredSettings::update_in(&root, &StoredSettings::default(), |stored| {
            stored.updater.channel = UpdateChannel::Dev;
            stored.updater.enabled = true;
        })
        .unwrap();
        assert_eq!(updated.updater.feed_url, DEFAULT_FEED_URL);
        assert_eq!(updated.updater.channel, UpdateChannel::Dev);
        assert!(updated.updater.enabled);
        let config = config_file::load_from(&root).unwrap();
        assert_eq!(config.updater.channel, UpdateChannel::Dev);
        assert!(config.updater.enabled);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn updater_defaults_are_disabled_with_the_built_in_feed() {
        let default = StoredSettings::default();
        assert!(!default.updater.enabled);
        assert_eq!(default.updater.feed_url, DEFAULT_FEED_URL);
        assert_eq!(default.updater.channel, UpdateChannel::Stable);
        assert_eq!(default.updater.last_check_unix, None);
        assert_eq!(default.updater.skipped_version, None);
    }
}
