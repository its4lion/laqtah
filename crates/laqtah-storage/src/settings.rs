//! Shared next-session defaults for the window, tray and automatic recording.
//! Field-wise transactions prevent one control surface overwriting unrelated changes.

use crate::storage;
use anyhow::{Context, Result, bail};
use laqtah_contract::{
    CONTRACT_VERSION, CaptureMode, CaptureSettings, Quality, ReplayStorage, UpdateChannel,
    VideoCodec, VideoEncoder,
};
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

/// The file the interface's defaults are stored in.
const FILE: &str = "settings.json";

/// The public update feed. It lives on the one-commit `dev-notes` branch and carries both
/// release channels; automatic checks stay off until the person enables them.
pub const DEFAULT_FEED_URL: &str =
    "https://raw.githubusercontent.com/its4lion/laqtah/dev-notes/release.json";

/// Notify-only update preferences. A new install starts with automatic checks off and the
/// public feed prefilled.
///
/// The check interval is enforced by the updater, not stored here: `last_check_unix` records the
/// last attempt so an automatic check runs at most once per day. A skipped version is remembered
/// until a newer release appears.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct UpdaterSettings {
    /// Release manifest location. Empty means no feed.
    pub feed_url: String,
    /// Which release the feed describes for this install.
    pub channel: UpdateChannel,
    /// Whether automatic checks are enabled. Manual checks still require a configured feed.
    pub enabled: bool,
    /// Seconds since the Unix epoch of the last check attempt, successful or not.
    pub last_check_unix: Option<u64>,
    /// The last version the person chose to skip.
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

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct StoredSettings {
    #[serde(default)]
    pub contract_version: u32,
    /// The selected capture target id.
    #[serde(default)]
    pub target_id: String,
    /// Replay buffer or one continuous full-session file. Old settings are a replay buffer.
    #[serde(default)]
    pub mode: CaptureMode,
    /// The selected quality, as the capability triplet.
    #[serde(default)]
    pub quality: Option<Quality>,
    /// The selected video codec. Old settings are H.264.
    #[serde(default)]
    pub codec: VideoCodec,
    /// Where the video encoder runs. Old settings let the engine choose.
    #[serde(default)]
    pub encoder: VideoEncoder,
    /// Replay buffer length in seconds.
    #[serde(default)]
    pub replay_seconds: u32,
    /// Where the replay ring is kept: Auto, RAM or Disk. Old settings are Auto.
    #[serde(default)]
    pub replay_storage: ReplayStorage,
    /// Constant video bitrate, in kbps.
    #[serde(default)]
    pub video_bitrate_kbps: u32,
    /// Ids of the audio sources to record.
    #[serde(default)]
    pub audio_source_ids: Vec<String>,
    #[serde(default)]
    pub audio_mix_first: bool,
    /// Per-source capture levels; an absent source records at 100%.
    #[serde(default)]
    pub audio_volumes: Vec<laqtah_contract::AudioVolume>,
    /// Downmix the selected microphone tracks when the clip is finalized. Old settings keep the
    /// captured channel layout.
    #[serde(default)]
    pub mic_mono: bool,
    /// Start recording when a game is detected, after the last save or stop.
    #[serde(default)]
    pub auto_record: bool,
    /// The default clip length for the Save button, shortcut and tray. `None` saves the full
    /// available buffer. Old settings have no field and keep the full buffer.
    #[serde(default)]
    pub save_seconds: Option<u32>,
    /// Play a short success or failure tone when a replay save finishes. Old settings have no
    /// field and start with the sound enabled.
    #[serde(default = "save_sound_default")]
    pub save_sound: bool,
    /// Start the background recorder and tray at desktop login. Old settings have no field and
    /// stay off.
    #[serde(default)]
    pub autostart: bool,
    /// The library may grow to this many gigabytes before the oldest clips are removed.
    /// Zero disables automatic cleanup; favorites are never removed.
    #[serde(default)]
    pub keep_gb: u32,
    /// Notify-only update check preferences. Old settings have no block and stay disabled.
    #[serde(default)]
    pub updater: UpdaterSettings,
}

/// Old settings files predate the save sound; it is on unless the user turned it off.
fn save_sound_default() -> bool {
    true
}

impl Default for StoredSettings {
    fn default() -> Self {
        let capture = CaptureSettings::default();
        Self {
            contract_version: CONTRACT_VERSION,
            target_id: capture.target_id,
            mode: capture.mode,
            quality: None,
            codec: capture.codec,
            encoder: capture.encoder,
            replay_seconds: capture.replay_seconds,
            replay_storage: capture.replay_storage,
            video_bitrate_kbps: capture.video_bitrate_kbps,
            audio_source_ids: capture.audio_source_ids,
            audio_mix_first: false,
            audio_volumes: capture.audio_volumes,
            mic_mono: false,
            auto_record: false,
            save_seconds: None,
            save_sound: true,
            autostart: false,
            keep_gb: 0,
            updater: UpdaterSettings::default(),
        }
    }
}

impl StoredSettings {
    /// Reads the stored defaults. A missing or damaged file yields `None`.
    pub fn load() -> Option<Self> {
        storage::config_dir()
            .ok()
            .and_then(|dir| storage::read_json::<StoredSettings>(&dir.join(FILE)).ok())
    }

    /// Adds the schema version and writes atomically. Failures are not fatal: the next
    /// change rewrites the file.
    pub fn save(&self) {
        if let Err(e) = Self::update(|stored| *stored = self.clone()) {
            eprintln!("The settings were not saved: {e:#}");
        }
    }

    /// Edit the latest snapshot under a process-shared lock, then atomically persist it.
    pub fn update(change: impl FnOnce(&mut Self)) -> Result<Self> {
        Self::update_in(&storage::config_dir()?, &Self::default(), change)
    }

    fn update_in(root: &Path, initial: &Self, change: impl FnOnce(&mut Self)) -> Result<Self> {
        std::fs::create_dir_all(root)?;
        let mut options = OpenOptions::new();
        options.create(true).truncate(false).read(true).write(true);
        #[cfg(unix)]
        {
            options.mode(0o600);
        }
        let lock = options.open(root.join("settings.lock"))?;
        let deadline = Instant::now() + Duration::from_secs(2);
        while !try_lock(&lock).context("Recording defaults are busy; try the change again")? {
            if Instant::now() >= deadline {
                bail!("Recording defaults are busy; try the change again");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let path = root.join(FILE);
        let mut stored =
            if path.exists() { storage::read_json::<Self>(&path)? } else { initial.clone() };
        if stored.contract_version > CONTRACT_VERSION {
            bail!("These settings belong to a newer Laqtah version; they were not overwritten");
        }
        change(&mut stored);
        stored.contract_version = CONTRACT_VERSION;
        storage::write_json(&path, &stored)?;
        Ok(stored)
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
            audio_source_ids,
            audio_mix_first,
            audio_volumes,
            mic_mono,
            auto_record,
            save_seconds,
            save_sound,
            autostart,
            keep_gb,
            updater
        );
    }

    /// Detection fills in the game name at start; stale session names are never reused.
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
        let percent = percent.min(laqtah_contract::AudioVolume::MAX_PERCENT);
        if let Some(volume) = self.audio_volumes.iter_mut().find(|volume| volume.id == id) {
            volume.percent = percent;
        } else {
            self.audio_volumes.push(laqtah_contract::AudioVolume { id: id.to_string(), percent });
        }
    }

    /// Migrate the last successful capture only when shared defaults do not yet exist.
    pub fn from_capture(capture: &CaptureSettings) -> Self {
        Self {
            target_id: capture.target_id.clone(),
            mode: capture.mode,
            quality: Some(capture.quality),
            codec: capture.codec,
            encoder: capture.encoder,
            replay_seconds: capture.replay_seconds,
            replay_storage: capture.replay_storage,
            video_bitrate_kbps: capture.video_bitrate_kbps,
            audio_source_ids: capture.audio_source_ids.clone(),
            audio_mix_first: capture.audio_mix_first,
            audio_volumes: capture.audio_volumes.clone(),
            mic_mono: capture.mic_mono,
            ..Default::default()
        }
    }
}

/// Tries to take the cross-process settings lock without blocking.
#[cfg(unix)]
fn try_lock(file: &File) -> std::io::Result<bool> {
    // SAFETY: flock receives a live descriptor; closing the file releases this lock.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(true);
    }
    let error = std::io::Error::last_os_error();
    if error.kind() == std::io::ErrorKind::WouldBlock { Ok(false) } else { Err(error) }
}

/// Windows equivalent of the Unix `flock` settings transaction. The lock is released when the
/// `File` is dropped by `update_in`.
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
    fn audio_volumes_survive_the_capture_round_trip_and_stale_windows_merge() {
        let mut capture = CaptureSettings {
            audio_source_ids: vec!["default_input".into(), "app:Game".into()],
            ..Default::default()
        };
        capture.set_audio_volume("default_input", 85);
        let stored = StoredSettings::from_capture(&capture);
        let restored = stored.capture();
        assert_eq!(restored.audio_volume("default_input"), 85);
        assert_eq!(restored.audio_volume("app:Game"), 100);

        let before = stored.clone();
        let mut desired = before.clone();
        desired.set_audio_volume("app:Game", 120);
        let mut latest = StoredSettings { auto_record: true, ..before.clone() };
        desired.merge_into(&before, &mut latest);
        assert!(latest.auto_record);
        assert_eq!(latest.audio_volume("app:Game"), 120);
        assert_eq!(latest.audio_volume("default_input"), 85);
        assert_eq!(latest.capture().audio_volume("app:Game"), 120);
    }

    #[test]
    fn old_settings_without_volumes_record_every_source_at_full_level() {
        let mut value = serde_json::to_value(StoredSettings::default()).unwrap();
        value.as_object_mut().unwrap().remove("audio_volumes");
        let stored: StoredSettings = serde_json::from_value(value).unwrap();
        assert!(stored.audio_volumes.is_empty());
        assert_eq!(stored.capture().audio_volume("default_input"), 100);
    }

    #[test]
    fn mono_input_survives_the_settings_round_trip_and_old_files_keep_the_captured_layout() {
        let stored = StoredSettings { mic_mono: true, ..Default::default() };
        let restored: StoredSettings =
            serde_json::from_str(&serde_json::to_string(&stored).unwrap()).unwrap();
        assert!(restored.mic_mono);
        assert!(restored.capture().mic_mono);

        let mut value = serde_json::to_value(StoredSettings::default()).unwrap();
        value.as_object_mut().unwrap().remove("mic_mono");
        let old: StoredSettings = serde_json::from_value(value).unwrap();
        assert!(!old.mic_mono);
        assert!(!old.capture().mic_mono);
    }

    #[test]
    fn a_stale_window_does_not_undo_a_mono_input_change() {
        let before = StoredSettings::default();
        let desired = StoredSettings { mic_mono: true, ..before.clone() };
        let mut latest = StoredSettings { auto_record: true, ..before.clone() };
        desired.merge_into(&before, &mut latest);
        assert!(latest.auto_record);
        assert!(latest.mic_mono);
    }

    #[test]
    fn old_settings_without_codec_choices_capture_h264_with_automatic_encoding() {
        let mut value = serde_json::to_value(StoredSettings::default()).unwrap();
        value.as_object_mut().unwrap().remove("codec");
        value.as_object_mut().unwrap().remove("encoder");
        let stored: StoredSettings = serde_json::from_value(value).unwrap();
        assert_eq!(stored.codec, VideoCodec::H264);
        assert_eq!(stored.encoder, VideoEncoder::Gpu);
        let capture = stored.capture();
        assert_eq!(capture.codec, VideoCodec::H264);
        assert_eq!(capture.encoder, VideoEncoder::Gpu);
    }

    #[test]
    fn codec_and_encoder_survive_the_capture_round_trip_and_stale_windows_merge() {
        let capture = CaptureSettings {
            codec: VideoCodec::Hevc,
            encoder: VideoEncoder::Gpu,
            ..Default::default()
        };
        let stored = StoredSettings::from_capture(&capture);
        let restored = stored.capture();
        assert_eq!(restored.codec, VideoCodec::Hevc);
        assert_eq!(restored.encoder, VideoEncoder::Gpu);

        let before = stored.clone();
        let mut desired = before.clone();
        desired.codec = VideoCodec::Av1;
        let mut latest = StoredSettings { auto_record: true, ..before.clone() };
        desired.merge_into(&before, &mut latest);
        assert!(latest.auto_record);
        assert_eq!(latest.codec, VideoCodec::Av1);
        assert_eq!(latest.encoder, VideoEncoder::Gpu);
        assert_eq!(latest.capture().codec, VideoCodec::Av1);
    }

    #[test]
    fn transactions_merge_independent_changes_without_touching_global_settings() {
        let root = std::env::temp_dir().join(crate::storage::new_clip_id());
        let before = StoredSettings::default();
        storage::write_json(&root.join(FILE), &before).unwrap();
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
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn save_length_survives_the_settings_round_trip_and_old_files_default_to_full_buffer() {
        let stored = StoredSettings { save_seconds: Some(60), ..Default::default() };
        let restored: StoredSettings =
            serde_json::from_str(&serde_json::to_string(&stored).unwrap()).unwrap();
        assert_eq!(restored.save_seconds, Some(60));

        let mut value = serde_json::to_value(StoredSettings::default()).unwrap();
        value.as_object_mut().unwrap().remove("save_seconds");
        let old: StoredSettings = serde_json::from_value(value).unwrap();
        assert_eq!(old.save_seconds, None);
    }

    #[test]
    fn old_settings_without_a_save_length_migrate_to_full_buffer() {
        let mut value = serde_json::to_value(StoredSettings::default()).unwrap();
        value.as_object_mut().unwrap().remove("save_seconds");
        let old: StoredSettings = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(old.save_seconds, None);

        let root = std::env::temp_dir().join(crate::storage::new_clip_id());
        storage::write_json(&root.join(FILE), &value).unwrap();
        let migrated = StoredSettings::update_in(&root, &StoredSettings::default(), |stored| {
            stored.save_seconds = Some(30)
        })
        .unwrap();
        assert_eq!(migrated.save_seconds, Some(30));
        let reloaded: StoredSettings = storage::read_json(&root.join(FILE)).unwrap();
        assert_eq!(reloaded.save_seconds, Some(30));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_stale_window_does_not_undo_a_tray_save_length_change() {
        let before = StoredSettings::default();
        let desired = StoredSettings { auto_record: true, ..before.clone() };
        let mut latest = StoredSettings { save_seconds: Some(120), ..before.clone() };
        desired.merge_into(&before, &mut latest);
        assert!(latest.auto_record);
        assert_eq!(latest.save_seconds, Some(120));
    }

    #[test]
    fn save_sound_survives_the_settings_round_trip_and_old_files_start_enabled() {
        let stored = StoredSettings { save_sound: false, ..Default::default() };
        let restored: StoredSettings =
            serde_json::from_str(&serde_json::to_string(&stored).unwrap()).unwrap();
        assert!(!restored.save_sound);

        let mut value = serde_json::to_value(StoredSettings::default()).unwrap();
        value.as_object_mut().unwrap().remove("save_sound");
        let old: StoredSettings = serde_json::from_value(value).unwrap();
        assert!(old.save_sound, "old settings keep the success chime on");
        assert!(StoredSettings::default().save_sound);

        let root = std::env::temp_dir().join(crate::storage::new_clip_id());
        let saved = StoredSettings::update_in(&root, &StoredSettings::default(), |stored| {
            stored.save_sound = false
        })
        .unwrap();
        assert!(!saved.save_sound);
        let reloaded: StoredSettings = storage::read_json(&root.join(FILE)).unwrap();
        assert!(!reloaded.save_sound);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_stale_window_does_not_undo_a_save_sound_change() {
        let before = StoredSettings::default();
        let desired = StoredSettings { save_sound: false, ..before.clone() };
        let mut latest = StoredSettings { auto_record: true, ..before.clone() };
        desired.merge_into(&before, &mut latest);
        assert!(latest.auto_record);
        assert!(!latest.save_sound);
    }

    #[test]
    fn autostart_survives_the_settings_round_trip_and_old_files_stay_off() {
        let stored = StoredSettings { autostart: true, ..Default::default() };
        let restored: StoredSettings =
            serde_json::from_str(&serde_json::to_string(&stored).unwrap()).unwrap();
        assert!(restored.autostart);

        let mut value = serde_json::to_value(StoredSettings::default()).unwrap();
        value.as_object_mut().unwrap().remove("autostart");
        let old: StoredSettings = serde_json::from_value(value).unwrap();
        assert!(!old.autostart);

        let root = std::env::temp_dir().join(crate::storage::new_clip_id());
        let saved = StoredSettings::update_in(&root, &StoredSettings::default(), |stored| {
            stored.autostart = true
        })
        .unwrap();
        assert!(saved.autostart);
        let reloaded: StoredSettings = storage::read_json(&root.join(FILE)).unwrap();
        assert!(reloaded.autostart);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_stale_window_does_not_undo_an_autostart_change() {
        let before = StoredSettings::default();
        let desired = StoredSettings { autostart: true, ..before.clone() };
        let mut latest = StoredSettings { auto_record: true, ..before.clone() };
        desired.merge_into(&before, &mut latest);
        assert!(latest.auto_record);
        assert!(latest.autostart);
    }

    #[test]
    fn replay_storage_survives_the_settings_round_trip_and_old_files_default_to_auto() {
        let stored = StoredSettings { replay_storage: ReplayStorage::Disk, ..Default::default() };
        let restored: StoredSettings =
            serde_json::from_str(&serde_json::to_string(&stored).unwrap()).unwrap();
        assert_eq!(restored.replay_storage, ReplayStorage::Disk);
        assert_eq!(restored.capture().replay_storage, ReplayStorage::Disk);

        let mut value = serde_json::to_value(StoredSettings::default()).unwrap();
        value.as_object_mut().unwrap().remove("replay_storage");
        let old: StoredSettings = serde_json::from_value(value).unwrap();
        assert_eq!(old.replay_storage, ReplayStorage::Auto);
        assert_eq!(old.capture().replay_storage, ReplayStorage::Auto);
    }

    #[test]
    fn a_stale_window_does_not_undo_a_replay_storage_change() {
        let before = StoredSettings::default();
        let desired = StoredSettings { replay_storage: ReplayStorage::Disk, ..before.clone() };
        let mut latest = StoredSettings { auto_record: true, ..before.clone() };
        desired.merge_into(&before, &mut latest);
        assert!(latest.auto_record);
        assert_eq!(latest.replay_storage, ReplayStorage::Disk);
    }

    #[test]
    fn capture_mode_survives_the_settings_round_trip_and_old_files_default_to_replay() {
        let stored = StoredSettings { mode: CaptureMode::Session, ..Default::default() };
        let restored: StoredSettings =
            serde_json::from_str(&serde_json::to_string(&stored).unwrap()).unwrap();
        assert_eq!(restored.mode, CaptureMode::Session);
        assert_eq!(restored.capture().mode, CaptureMode::Session);

        let mut value = serde_json::to_value(StoredSettings::default()).unwrap();
        value.as_object_mut().unwrap().remove("mode");
        let old: StoredSettings = serde_json::from_value(value).unwrap();
        assert_eq!(old.mode, CaptureMode::Replay);
        assert_eq!(old.capture().mode, CaptureMode::Replay);
    }

    #[test]
    fn a_stale_window_does_not_undo_a_capture_mode_change() {
        let before = StoredSettings::default();
        let desired = StoredSettings { mode: CaptureMode::Session, ..before.clone() };
        let mut latest = StoredSettings { auto_record: true, ..before.clone() };
        desired.merge_into(&before, &mut latest);
        assert!(latest.auto_record);
        assert_eq!(latest.mode, CaptureMode::Session);
    }

    #[test]
    fn updater_defaults_are_disabled_and_old_settings_keep_them_off() {
        let default = StoredSettings::default();
        assert!(!default.updater.enabled);
        assert_eq!(default.updater.feed_url, DEFAULT_FEED_URL);
        assert_eq!(default.updater.channel, UpdateChannel::Stable);
        assert_eq!(default.updater.last_check_unix, None);
        assert_eq!(default.updater.skipped_version, None);

        let mut value = serde_json::to_value(StoredSettings::default()).unwrap();
        value.as_object_mut().unwrap().remove("updater");
        let old: StoredSettings = serde_json::from_value(value).unwrap();
        assert_eq!(old.updater, UpdaterSettings::default());
    }

    #[test]
    fn updater_settings_survive_the_round_trip_and_a_stale_window_merge() {
        let stored = StoredSettings {
            updater: UpdaterSettings {
                feed_url: "https://example.com/laqtah.json".into(),
                channel: UpdateChannel::Dev,
                enabled: true,
                last_check_unix: Some(1_700_000_000),
                skipped_version: Some("1.2.3".into()),
            },
            ..StoredSettings::default()
        };
        let restored: StoredSettings =
            serde_json::from_str(&serde_json::to_string(&stored).unwrap()).unwrap();
        assert_eq!(restored.updater, stored.updater);

        let before = stored.clone();
        let mut desired = before.clone();
        desired.updater.skipped_version = Some("2.0.0".into());
        let mut latest = StoredSettings { auto_record: true, ..before.clone() };
        desired.merge_into(&before, &mut latest);
        assert!(latest.auto_record);
        assert_eq!(latest.updater.skipped_version.as_deref(), Some("2.0.0"));
    }

    #[test]
    fn damaged_settings_are_not_replaced_with_silent_defaults() {
        let root = std::env::temp_dir().join(crate::storage::new_clip_id());
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(FILE), b"damaged settings").unwrap();
        assert!(
            StoredSettings::update_in(&root, &StoredSettings::default(), |settings| {
                settings.auto_record = true
            })
            .is_err()
        );
        assert_eq!(std::fs::read(root.join(FILE)).unwrap(), b"damaged settings");
        std::fs::remove_dir_all(root).unwrap();
    }
}
