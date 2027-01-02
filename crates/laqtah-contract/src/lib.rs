//! The recording contract.
//!
//! This is the single agreed vocabulary between the background controller, the CLI and the
//! desktop interface. It is deliberately independent of the capture engine: source ids are
//! opaque strings, friendly labels are presentation data, and nothing in here mentions GSR, WGC
//! or FFmpeg. The contract is versioned so an old client can be told that it is out of date.

use serde::{Deserialize, Serialize};

/// Version of the wire contract.
pub const CONTRACT_VERSION: u32 = 40;
/// Days a trashed clip or draft is kept before automatic permanent deletion.
pub const DEFAULT_TRASH_RETENTION_DAYS: u32 = 7;
fn default_trash_retention_days() -> u32 {
    DEFAULT_TRASH_RETENTION_DAYS
}
/// Maximum size of one JSON request or reply line on the private controller socket.
pub const MAX_IPC_LINE_BYTES: usize = 32 * 1024 * 1024;

/// Preferred replay shortcut for a new registration, in XDG shortcut syntax.
pub const DEFAULT_REPLAY_SHORTCUT: &str = "CTRL+SHIFT+F8";

/// How many save shortcuts one person may register. The primary full-buffer key counts too.
pub const MAX_SAVE_SHORTCUTS: usize = 8;

/// The clip lengths offered for an additional save key.
pub const SAVE_SHORTCUT_SECONDS: [u32; 3] = [30, 60, 120];

/// One global save key and how much of the replay it saves.
///
/// `seconds: None` is the primary key and saves the full available buffer. A numbered key saves
/// only that many seconds. The primary key is always kept first in [`DesktopStatus::shortcuts`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveShortcut {
    pub trigger: String,
    #[serde(default)]
    pub seconds: Option<u32>,
}

impl SaveShortcut {
    pub fn new(trigger: impl Into<String>, seconds: Option<u32>) -> Self {
        Self { trigger: trigger.into(), seconds }
    }

    /// Whether this is the full-buffer primary key.
    pub fn is_primary(&self) -> bool {
        self.seconds.is_none()
    }

    /// The same checks the controller applies before a binding is stored or bound.
    pub fn validate(&self) -> Result<(), String> {
        let trigger = self.trigger.trim();
        if trigger.is_empty() {
            return Err("A save key needs a shortcut".into());
        }
        if trigger.len() > 128 {
            return Err("That save shortcut is too long".into());
        }
        if !trigger.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'_')) {
            return Err("That save shortcut contains unsupported characters".into());
        }
        if let Some(seconds) = self.seconds
            && !(1..=3600).contains(&seconds)
        {
            return Err("A clip key length must be between 1 and 3600 seconds".into());
        }
        Ok(())
    }

    /// Shortcut triggers are compared without regard to the desktop's letter case.
    pub fn same_trigger(&self, trigger: &str) -> bool {
        self.trigger.trim().eq_ignore_ascii_case(trigger.trim())
    }
}

/// What one capture session records.
///
/// `Replay` keeps a rolling buffer and saves selected history on demand. `Session` writes one
/// file continuously from Start to Stop, like a full-game session recording.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureMode {
    #[default]
    Replay,
    Session,
}

impl CaptureMode {
    /// Every choice in interface order.
    pub const ALL: [Self; 2] = [Self::Replay, Self::Session];

    /// The label shown in the interface.
    pub fn label(self) -> &'static str {
        match self {
            Self::Replay => "Replay buffer",
            Self::Session => "Full session (records until you stop)",
        }
    }

    /// The stable settings token. Serde uses the same spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Replay => "replay",
            Self::Session => "session",
        }
    }

    /// Reads a token produced by [`Self::as_str`].
    pub fn from_token(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == token)
    }

    /// Whether this mode writes one continuous file instead of a replay buffer.
    pub fn is_session(self) -> bool {
        self == Self::Session
    }
}

/// The clear refusal for a replay save while a full session is being written.
pub const SESSION_SAVE_MESSAGE: &str =
    "Full session recording is written continuously; stop recording to finish and save it.";

/// Where the replay ring is kept while it fills.
///
/// `Auto` is a preference, not a session mode: the controller resolves it to [`Self::Ram`] or
/// [`Self::Disk`] before the engine opens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplayStorage {
    /// Keep the ring in RAM when the guarded estimate fits this machine, otherwise on disk.
    #[default]
    Auto,
    /// Keep the ring in RAM; the start is refused when the guarded estimate does not fit.
    Ram,
    /// Keep the ring on disk in the library folder; the start is refused without disk replay.
    Disk,
}

impl ReplayStorage {
    /// Every choice in interface order.
    pub const ALL: [Self; 3] = [Self::Auto, Self::Ram, Self::Disk];

    /// The label shown in the interface.
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (recommended)",
            Self::Ram => "RAM",
            Self::Disk => "Disk",
        }
    }

    /// The stable settings/session token. Serde uses the same spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Ram => "ram",
            Self::Disk => "disk",
        }
    }

    /// Reads a token produced by [`Self::as_str`].
    pub fn from_token(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|storage| storage.as_str() == token)
    }

    /// The GSR argument value. `Auto` never reaches the engine; it maps to RAM defensively.
    pub fn gsr_token(self) -> &'static str {
        match self {
            Self::Auto | Self::Ram => "ram",
            Self::Disk => "disk",
        }
    }
}

/// Machine resources used by the replay storage policy.
///
/// The platform capability discovery leaves this `None`; the controller fills it for the
/// current library root so the disk figure describes the folder replays are actually saved to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryInfo {
    /// Total physical memory, in megabytes.
    pub total_mb: u64,
    /// Currently available physical memory, in megabytes.
    pub available_mb: u64,
    /// Free space in the library folder, in megabytes.
    pub disk_free_mb: u64,
    /// Whether the installed engine can keep its replay ring on disk.
    pub disk_replay_supported: bool,
}

/// What the capture engine can do on this machine.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Capabilities {
    pub contract_version: u32,
    pub engine: String,
    pub engine_version: String,
    /// Capture targets, for example a monitor or the desktop portal.
    pub capture_targets: Vec<CaptureTarget>,
    /// Audio sources that can be recorded, each in its own track.
    pub audio_sources: Vec<AudioSource>,
    /// A real backend track ceiling, including a compatibility mix; `None` when undocumented.
    pub max_audio_tracks: Option<usize>,
    /// Largest independently validated source count, informational rather than enforced.
    pub tested_audio_tracks: usize,
    /// Device capture can remain available when application discovery is unavailable.
    pub audio_source_warning: Option<String>,
    /// Selectable output resolutions and frame rates.
    pub qualities: Vec<Quality>,
    /// Codecs the engine can encode on this machine. Empty means unknown; the interface then
    /// offers every codec and the engine validates the choice at start.
    #[serde(default)]
    pub video_codecs: Vec<VideoCodec>,
    /// Selectable video bitrates, in kbps.
    #[serde(default)]
    pub video_bitrate_options: Vec<u32>,
    /// Selectable replay durations, in seconds.
    pub replay_seconds_options: Vec<u32>,
    /// Whether the engine can keep a replay buffer in memory.
    pub supports_replay: bool,
    /// Whether the engine can record one continuous full-session file. The Windows WGC adapter
    /// now has a source implementation; old capability reports load as unsupported.
    #[serde(default)]
    pub supports_session_recording: bool,
    /// Machine RAM and library disk resources. Discovery leaves it empty; the controller fills
    /// it so the interface and the start guard use the same numbers.
    #[serde(default)]
    pub memory: Option<MemoryInfo>,
}

/// A capture target.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureTarget {
    /// Opaque, engine specific id.
    pub id: String,
    /// Friendly name for the interface.
    pub label: String,
    pub kind: CaptureTargetKind,
    /// Native resolution, when the target has one.
    pub native_width: Option<u32>,
    pub native_height: Option<u32>,
}

/// The kind of a capture target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureTargetKind {
    Monitor,
    /// The desktop portal, which asks the user for permission.
    Portal,
    Window,
}

/// An audio source that can be recorded.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioSource {
    /// Opaque, engine specific id. This is what gets persisted, not the label.
    pub id: String,
    /// Friendly name for the interface.
    pub label: String,
    pub kind: AudioSourceKind,
}

/// The kind of an audio source.
///
/// The distinction matters: an input is a microphone, an output monitor is the loopback of a
/// playback device. Recording a microphone is an explicit user choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioSourceKind {
    /// A capture device, for example a microphone.
    Input,
    /// The monitor of a playback device, for example a game bus.
    OutputMonitor,
    /// A playback device captured directly.
    Output,
    /// The default input or output of the audio server.
    DefaultInput,
    DefaultOutput,
    /// Audio belonging to one application, not an output-device mix.
    Application,
    /// The engine could not classify the source.
    Unknown,
}

/// A supported output quality.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quality {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

impl Quality {
    /// The `1280x720@30` label used in the interface.
    pub fn label(&self) -> String {
        format!("{}x{}@{}", self.width, self.height, self.fps)
    }
}

/// A video codec the engine can encode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoCodec {
    #[default]
    H264,
    Hevc,
    Av1,
    Vp8,
    Vp9,
}

impl VideoCodec {
    /// Every codec in interface order.
    pub const ALL: [Self; 5] = [Self::H264, Self::Hevc, Self::Av1, Self::Vp8, Self::Vp9];

    /// The label shown in the interface.
    pub fn label(self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::Hevc => "H.265 (HEVC)",
            Self::Av1 => "AV1",
            Self::Vp8 => "VP8",
            Self::Vp9 => "VP9",
        }
    }

    /// The token the Linux engine expects after `-k`.
    pub fn gsr_token(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::Hevc => "hevc",
            Self::Av1 => "av1",
            Self::Vp8 => "vp8",
            Self::Vp9 => "vp9",
        }
    }

    /// Reads a token produced by [`Self::gsr_token`].
    pub fn from_gsr_token(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|codec| codec.gsr_token() == token)
    }
}

/// Where the video encoder runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoEncoder {
    /// The GPU encoder.
    #[default]
    Gpu,
    Cpu,
}

impl VideoEncoder {
    /// Every encoder in interface order.
    pub const ALL: [Self; 2] = [Self::Gpu, Self::Cpu];

    /// The label shown in the interface.
    pub fn label(self) -> &'static str {
        match self {
            Self::Gpu => "GPU",
            Self::Cpu => "CPU",
        }
    }

    /// The token the Linux engine expects after `-encoder`.
    pub fn gsr_token(self) -> &'static str {
        match self {
            Self::Gpu => "gpu",
            Self::Cpu => "cpu",
        }
    }

    /// Reads a token produced by [`Self::gsr_token`].
    pub fn from_gsr_token(token: &str) -> Option<Self> {
        match token {
            "gpu" => Some(Self::Gpu),
            "cpu" => Some(Self::Cpu),
            _ => None,
        }
    }
}

/// A capture volume for one audio source.
///
/// The percent is relative to the level the source had before the session started: 100 leaves
/// it unchanged, 50 records at half that level and 150 boosts it. Absent entries mean 100.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioVolume {
    /// The audio source id this volume applies to.
    pub id: String,
    /// The per-source capture level, in percent.
    pub percent: u8,
}

impl AudioVolume {
    /// The highest capture level the interface offers.
    pub const MAX_PERCENT: u8 = 150;
}

/// The capture configuration the controller was started with.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureSettings {
    /// Id of the selected capture target.
    pub target_id: String,
    /// The name of the recording. It decides the folder the clip is filed under.
    pub game_name: Option<String>,
    /// Ids of the selected audio sources, in recording order.
    pub audio_source_ids: Vec<String>,
    /// Whether this session fills a replay buffer or records until stopped.
    pub mode: CaptureMode,
    /// Add a first playback mix while retaining the independent tracks.
    pub audio_mix_first: bool,
    /// Per-source capture levels; a source without an entry records at 100%.
    pub audio_volumes: Vec<AudioVolume>,
    /// Downmix every selected microphone track to one channel when the clip is finalized.
    pub mic_mono: bool,
    pub quality: Quality,
    /// Video codec of the saved replay.
    pub codec: VideoCodec,
    /// Where the video encoder runs.
    pub encoder: VideoEncoder,
    /// Length of the replay buffer, in seconds.
    pub replay_seconds: u32,
    /// Where the replay ring is kept. Full session mode ignores this and always writes to disk.
    pub replay_storage: ReplayStorage,
    /// Constant video bitrate in kbps, so the memory use stays predictable.
    pub video_bitrate_kbps: u32,
    /// Bitrate of every audio track, in kbps.
    pub audio_bitrate_kbps: u32,
    /// Reuse a previously granted portal session instead of asking again.
    pub restore_portal_session: bool,
}

impl Default for CaptureSettings {
    fn default() -> Self {
        Self {
            target_id: String::new(),
            game_name: None,
            audio_source_ids: Vec::new(),
            mode: CaptureMode::Replay,
            audio_mix_first: false,
            audio_volumes: Vec::new(),
            mic_mono: false,
            quality: Quality { width: 1920, height: 1080, fps: 30 },
            codec: VideoCodec::H264,
            encoder: VideoEncoder::Gpu,
            replay_seconds: 300,
            replay_storage: ReplayStorage::Auto,
            video_bitrate_kbps: 15_000,
            audio_bitrate_kbps: 160,
            restore_portal_session: false,
        }
    }
}

impl CaptureSettings {
    /// The headroom multiplier the controller applies to the encoded payload estimate.
    pub const MEMORY_SAFETY_FACTOR: f64 = 2.5;
    /// The fixed process/runtime overhead the controller adds to the guarded estimate.
    pub const MEMORY_OVERHEAD_MEGABYTES: f64 = 256.0;
    /// The smallest free space a full session may start with, in megabytes.
    pub const SESSION_MIN_DISK_MB: f64 = 2048.0;

    /// Whether this capture writes one continuous session file.
    pub fn is_session(&self) -> bool {
        self.mode.is_session()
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

    pub fn has_compatibility_mix(&self) -> bool {
        self.audio_mix_first && self.audio_source_ids.len() > 1
    }

    pub fn audio_track_count(&self) -> usize {
        self.audio_source_ids.len() + usize::from(self.has_compatibility_mix())
    }

    /// Encoded payload only; the controller adds its measured safety margin separately.
    pub fn estimated_payload_megabytes(&self) -> f64 {
        self.payload_megabytes_per_second() * self.replay_seconds as f64
    }

    /// Encoded megabytes the selected bitrates produce in one second.
    pub fn payload_megabytes_per_second(&self) -> f64 {
        (self.video_bitrate_kbps as f64
            + self.audio_bitrate_kbps as f64 * self.audio_track_count() as f64)
            / 8000.0
    }

    /// Encoded megabytes one hour of full-session recording produces at the selected bitrates.
    pub fn session_hour_megabytes(&self) -> f64 {
        self.payload_megabytes_per_second() * 3600.0
    }

    /// The guarded estimate the storage policy compares with this machine's RAM budget.
    /// This is the number shown in Settings → Recording.
    pub fn estimated_guarded_megabytes(&self) -> f64 {
        self.estimated_payload_megabytes() * Self::MEMORY_SAFETY_FACTOR
            + Self::MEMORY_OVERHEAD_MEGABYTES
    }

    /// The storage policy for this capture on the given machine.
    pub fn replay_policy(&self, memory: &MemoryInfo) -> ReplayPolicy {
        ReplayPolicy::new(self.estimated_payload_megabytes(), memory)
    }

    /// Resolves the requested mode for this machine. The result is never `Auto`; a failure
    /// carries the exact numbers so the controller can refuse the start without guessing.
    pub fn resolve_replay_storage(
        &self,
        memory: &MemoryInfo,
    ) -> std::result::Result<ReplayStorage, String> {
        self.replay_policy(memory).resolve(self.replay_storage)
    }

    /// How many seconds fit in this machine's RAM budget at the current bitrate and track count.
    /// The controller also validates the 2..=3600 range, so this is capped to 3600.
    pub fn max_ram_replay_seconds(&self, memory: &MemoryInfo) -> u32 {
        self.replay_policy(memory).max_ram_replay_seconds(self.payload_megabytes_per_second())
    }
}

/// The pure replay storage policy shared by the controller and the interface.
///
/// One policy decides whether RAM fits, what disk needs, and which concrete mode a session will
/// use. The controller refuses a start from the same values the interface displays.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReplayPolicy {
    /// Encoded payload, in megabytes.
    pub payload_mb: f64,
    /// Encoded payload plus the safety factor and process overhead.
    pub guarded_mb: f64,
    /// A quarter of total RAM, clamped to 512..=4096 MB.
    pub ram_budget_mb: f64,
    /// Currently available RAM, in megabytes.
    pub available_ram_mb: f64,
    /// Whether the guarded estimate fits the budget and leaves the free-RAM reserve.
    pub fits_ram: bool,
    /// Free disk the replay needs, in megabytes.
    pub disk_need_mb: f64,
    /// Free space in the library folder, in megabytes.
    pub disk_free_mb: f64,
    /// Whether the engine can keep its replay ring on disk at all.
    pub disk_replay_supported: bool,
    /// Whether disk replay is supported and has enough free space.
    pub fits_disk: bool,
}

impl ReplayPolicy {
    /// Fraction of total RAM the replay budget may use.
    pub const RAM_BUDGET_FRACTION: f64 = 0.25;
    /// Smallest RAM budget, in megabytes.
    pub const RAM_BUDGET_MIN_MB: f64 = 512.0;
    /// Largest RAM budget, in megabytes.
    pub const RAM_BUDGET_MAX_MB: f64 = 4096.0;
    /// RAM that must remain free after the guarded estimate is allocated.
    pub const RAM_FREE_RESERVE_MB: f64 = 1024.0;
    /// Disk headroom multiplier for the encoded payload.
    pub const DISK_NEED_FACTOR: f64 = 1.2;
    /// Fixed disk overhead for container and write headroom, in megabytes.
    pub const DISK_NEED_OVERHEAD_MB: f64 = 512.0;

    /// Applies the policy arithmetic to an encoded payload estimate and machine resources.
    pub fn new(payload_mb: f64, memory: &MemoryInfo) -> Self {
        let guarded_mb = payload_mb * CaptureSettings::MEMORY_SAFETY_FACTOR
            + CaptureSettings::MEMORY_OVERHEAD_MEGABYTES;
        let ram_budget_mb = (memory.total_mb as f64 * Self::RAM_BUDGET_FRACTION)
            .clamp(Self::RAM_BUDGET_MIN_MB, Self::RAM_BUDGET_MAX_MB);
        let available_ram_mb = memory.available_mb as f64;
        let fits_ram = guarded_mb <= ram_budget_mb
            && available_ram_mb - guarded_mb >= Self::RAM_FREE_RESERVE_MB;
        let disk_need_mb = payload_mb * Self::DISK_NEED_FACTOR + Self::DISK_NEED_OVERHEAD_MB;
        let disk_free_mb = memory.disk_free_mb as f64;
        let fits_disk = memory.disk_replay_supported && disk_free_mb >= disk_need_mb;
        Self {
            payload_mb,
            guarded_mb,
            ram_budget_mb,
            available_ram_mb,
            fits_ram,
            disk_need_mb,
            disk_free_mb,
            disk_replay_supported: memory.disk_replay_supported,
            fits_disk,
        }
    }

    /// Resolves a requested mode to a concrete session mode, or explains why it cannot start.
    pub fn resolve(&self, requested: ReplayStorage) -> std::result::Result<ReplayStorage, String> {
        match requested {
            ReplayStorage::Ram => {
                if self.fits_ram {
                    Ok(ReplayStorage::Ram)
                } else {
                    Err(self.ram_error())
                }
            }
            ReplayStorage::Disk => {
                if !self.disk_replay_supported {
                    Err(self.disk_unsupported_error())
                } else if self.disk_free_mb < self.disk_need_mb {
                    Err(self.disk_space_error())
                } else {
                    Ok(ReplayStorage::Disk)
                }
            }
            ReplayStorage::Auto => {
                if self.fits_ram {
                    Ok(ReplayStorage::Ram)
                } else if self.fits_disk {
                    Ok(ReplayStorage::Disk)
                } else {
                    Err(self.auto_error())
                }
            }
        }
    }

    /// Seconds that fit the smaller of the RAM budget and the free-RAM reserve.
    pub fn max_ram_replay_seconds(&self, payload_mb_per_second: f64) -> u32 {
        if payload_mb_per_second <= 0.0 {
            return 3600;
        }
        let usable =
            self.ram_budget_mb.min((self.available_ram_mb - Self::RAM_FREE_RESERVE_MB).max(0.0));
        let guarded_payload = (usable - CaptureSettings::MEMORY_OVERHEAD_MEGABYTES).max(0.0)
            / CaptureSettings::MEMORY_SAFETY_FACTOR;
        (guarded_payload / payload_mb_per_second).floor().clamp(0.0, 3600.0) as u32
    }

    fn ram_error(&self) -> String {
        format!(
            "RAM replay does not fit: the guarded estimate is {:.0} MB, this machine's RAM budget is {:.0} MB, and {:.0} MB RAM is free (at least {:.0} MB must stay free). Choose Disk storage or a smaller buffer.",
            self.guarded_mb,
            self.ram_budget_mb,
            self.available_ram_mb,
            Self::RAM_FREE_RESERVE_MB,
        )
    }

    fn disk_unsupported_error(&self) -> String {
        format!(
            "Disk replay is not available with this capture engine; its replay buffer is RAM-only. Disk would need about {:.0} MB free in the library folder, where {:.0} MB is available. Choose RAM storage or a smaller buffer.",
            self.disk_need_mb, self.disk_free_mb,
        )
    }

    fn disk_space_error(&self) -> String {
        format!(
            "Disk replay needs about {:.0} MB free in the library folder, but only {:.0} MB is available. Free space or choose a smaller buffer.",
            self.disk_need_mb, self.disk_free_mb,
        )
    }

    fn auto_error(&self) -> String {
        let disk = if self.disk_replay_supported {
            format!(
                "Disk needs about {:.0} MB free and {:.0} MB is available",
                self.disk_need_mb, self.disk_free_mb
            )
        } else {
            "Disk storage is unavailable with this capture engine".to_string()
        };
        format!(
            "Auto replay storage cannot start: RAM needs a guarded {:.0} MB within the {:.0} MB budget with {:.0} MB free (at least {:.0} MB must stay free), and {disk}. Reduce the buffer or free up space.",
            self.guarded_mb,
            self.ram_budget_mb,
            self.available_ram_mb,
            Self::RAM_FREE_RESERVE_MB,
        )
    }
}

/// The state of the background recorder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureStatus {
    Stopped,
    Starting,
    /// The buffer is filling and does not hold the full duration yet.
    Filling,
    /// The buffer is full and holds the requested duration.
    Ready,
    /// A full session is being written continuously.
    Recording,
    Saving,
    Failed,
}

/// The observable state of the recorder.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureState {
    pub status: CaptureStatus,
    /// The capture mode of this state.
    pub mode: CaptureMode,
    /// The settings the recorder is running with.
    pub settings: Option<CaptureSettings>,
    /// The length of the replay buffer, in seconds.
    pub buffer_seconds: u32,
    /// How much history is probably available, in seconds. This is an estimate.
    pub available_seconds_estimate: u32,
    /// When the current session started.
    pub started_at_unix: Option<u64>,
    /// The clip that was saved last.
    pub last_saved: Option<ClipSummary>,
    /// The last error, when the state is `failed`.
    pub error: Option<String>,
    /// The game the compositor currently sees, for the interface while it waits.
    #[serde(default)]
    pub detected_game: Option<String>,
}

/// A clip in the library.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipSummary {
    pub clip_id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Length of the saved video file in bytes, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    pub created_at_unix: u64,
    pub duration_seconds: f64,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Labels of the recorded audio sources, in track order.
    pub audio_labels: Vec<String>,
    /// The game this clip was recorded from, when it is known.
    pub game: Option<String>,
    /// Whether the user starred this clip. Stars follow the clip id, live in a small
    /// side file, and protect a clip from automatic cleanup.
    #[serde(default)]
    pub favorite: bool,
}

/// The audio track layout of a saved clip.
///
/// The stream map is explicit on purpose: track order and identity are never guessed from
/// labels, and the combined compatibility track is marked so it is never mixed with its own
/// components.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipMetadata {
    pub clip_id: String,
    pub contract_version: u32,
    pub created_at_unix: u64,
    pub duration_seconds: f64,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub video_stream_index: u32,
    pub audio_tracks: Vec<AudioTrack>,
    pub game: Option<String>,
}

/// One recorded audio source inside a clip.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioTrack {
    /// Index of the stream inside the container.
    pub stream_index: u32,
    /// The source id that was recorded, when it is known.
    pub source_id: Option<String>,
    /// The friendly name of the source.
    pub label: String,
    pub codec: String,
    pub channels: u32,
    pub sample_rate: u32,
    /// True for a compatibility mix of the other tracks, which must never be played together
    /// with the tracks it was built from.
    pub is_combined: bool,
}

/// The result of a save request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveResult {
    /// The id the caller sent with the request, echoed back.
    pub request_id: String,
    pub clip_id: String,
    /// The final path of the saved file.
    pub path: String,
    /// The measured duration of the saved file.
    pub duration_seconds: f64,
    /// The time the save was accepted.
    pub requested_at_unix: u64,
    /// The time the engine confirmed the save.
    pub completed_at_unix: u64,
    pub audio_track_count: usize,
}

/// A request to save the replay buffer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveRequest {
    pub request_id: String,
    /// How much of the buffer to save, `None` saves everything that is there.
    pub seconds: Option<u64>,
}

/// How one kept span hands over to the next span on the timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransitionKind {
    #[default]
    None,
    /// Dip through black between the two spans.
    Fade,
    /// Dip through white between the two spans.
    FadeWhite,
}

impl TransitionKind {
    pub const ALL: [TransitionKind; 3] =
        [TransitionKind::None, TransitionKind::Fade, TransitionKind::FadeWhite];

    pub fn label(self) -> &'static str {
        match self {
            TransitionKind::None => "None",
            TransitionKind::Fade => "Fade black",
            TransitionKind::FadeWhite => "Fade white",
        }
    }
}

fn default_transition_seconds() -> f64 {
    0.5
}

fn default_speed() -> f64 {
    1.0
}

fn default_transform_scale() -> f32 {
    1.0
}

fn default_audio_volume() -> f32 {
    1.0
}

/// Per-span picture framing transform, applied over the output frame background.
///
/// Offsets are normalised fractions of the output frame's width and height and `rotation` is in
/// degrees clockwise about the centre of the frame.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VideoTransform {
    #[serde(default = "default_transform_scale")]
    pub scale: f32,
    #[serde(default)]
    pub offset_x: f32,
    #[serde(default)]
    pub offset_y: f32,
    #[serde(default)]
    pub rotation: f32,
}

impl Default for VideoTransform {
    fn default() -> Self {
        Self { scale: 1.0, offset_x: 0.0, offset_y: 0.0, rotation: 0.0 }
    }
}

impl VideoTransform {
    pub fn is_identity(&self) -> bool {
        (self.scale - 1.0).abs() < 1e-5
            && self.offset_x.abs() < 1e-5
            && self.offset_y.abs() < 1e-5
            && self.rotation.abs() < 1e-5
    }
}

/// One kept source span of the recording, in seconds from its source clip's start.
///
/// Spans are played back to back along the timeline. `source` indexes the edit's source
/// list: 0 is the primary clip, 1+ is `EditModel::sources[source - 1]`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EditSegment {
    pub start: f64,
    pub end: f64,
    #[serde(default)]
    pub source: u16,
    /// Empty timeline seconds before this span. Non-ripple trims change this instead of moving
    /// later spans; gaps are black/silent in exports and can be closed to ripple them away.
    #[serde(default)]
    pub gap_before: f64,
    /// Playback speed multiplier. `0.0` holds a single frozen frame for the span's length.
    #[serde(default = "default_speed")]
    pub speed: f64,
    /// Plays the span backwards when true. A freeze holds the end frame instead of the start.
    #[serde(default)]
    pub reverse: bool,
    /// Transition from this span into the next span on the timeline.
    #[serde(default)]
    pub transition: TransitionKind,
    #[serde(default = "default_transition_seconds")]
    pub transition_seconds: f64,
    /// Picture scale, offset and rotation for this span.
    #[serde(default)]
    pub transform: VideoTransform,
    /// Linear audio gain for the span's linked audio, `1.0` is unity.
    #[serde(default = "default_audio_volume")]
    pub volume: f32,
    /// Linked audio fade-in duration in seconds.
    #[serde(default)]
    pub fade_in: f32,
    /// Linked audio fade-out duration in seconds.
    #[serde(default)]
    pub fade_out: f32,
}

impl EditSegment {
    /// A primary-source span at normal speed with no transition.
    pub fn new(start: f64, end: f64) -> Self {
        Self {
            start,
            end,
            source: 0,
            gap_before: 0.0,
            speed: default_speed(),
            reverse: false,
            transition: TransitionKind::None,
            transition_seconds: default_transition_seconds(),
            transform: VideoTransform::default(),
            volume: default_audio_volume(),
            fade_in: 0.0,
            fade_out: 0.0,
        }
    }

    /// Whether the span holds one frame for its whole duration.
    pub fn is_freeze(&self) -> bool {
        !self.speed.is_finite() || self.speed <= 0.0
    }

    /// The span's played length on the timeline, after speed changes.
    pub fn length(&self) -> f64 {
        let source_length = (self.end - self.start).max(0.0);
        if self.is_freeze() { source_length } else { source_length / self.speed }
    }

    /// Maps a timeline moment inside this span to a source second, respecting speed, reverse
    /// and freeze.
    pub fn source_at(&self, local_seconds: f64) -> f64 {
        let local = local_seconds.clamp(0.0, self.length());
        if self.is_freeze() {
            return if self.reverse { (self.end - 0.05).max(self.start) } else { self.start };
        }
        let offset = local * self.speed;
        if self.reverse {
            (self.end - offset).clamp(self.start, self.end)
        } else {
            (self.start + offset).clamp(self.start, self.end)
        }
    }

    /// Maps a source second inside this span to its local timeline second, or `None` when the
    /// source moment falls outside the span.
    pub fn local_time(&self, source_seconds: f64) -> Option<f64> {
        if source_seconds < self.start - 1e-9 || source_seconds > self.end + 1e-9 {
            return None;
        }
        if self.is_freeze() {
            return Some(0.0);
        }
        let offset =
            if self.reverse { self.end - source_seconds } else { source_seconds - self.start };
        Some((offset / self.speed).clamp(0.0, self.length()))
    }
}

/// Duration of the incoming transition dip at the start of span `index`, shared by preview,
/// export video and export audio.
pub fn transition_fade_in(spans: &[EditSegment], index: usize) -> f64 {
    if index == 0 || index >= spans.len() {
        return 0.0;
    }
    let previous = spans[index - 1];
    let current = spans[index];
    if current.gap_before > 0.001 || previous.transition == TransitionKind::None {
        return 0.0;
    }
    (previous.transition_seconds / 2.0).min(previous.length()).min(current.length())
}

/// Duration of the outgoing transition dip at the end of span `index`.
pub fn transition_fade_out(spans: &[EditSegment], index: usize) -> f64 {
    if index + 1 >= spans.len() {
        return 0.0;
    }
    let current = spans[index];
    let next = spans[index + 1];
    if next.gap_before > 0.001 || current.transition == TransitionKind::None {
        return 0.0;
    }
    (current.transition_seconds / 2.0).min(current.length()).min(next.length())
}

/// Output frame shape for an edited clip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameAspect {
    #[default]
    Original,
    /// 16:9 landscape.
    Landscape,
    /// 9:16 vertical, for Shorts, Reels and TikTok.
    Portrait,
    /// 1:1 square.
    Square,
}

impl FrameAspect {
    pub const ALL: [FrameAspect; 4] =
        [FrameAspect::Original, FrameAspect::Landscape, FrameAspect::Portrait, FrameAspect::Square];

    pub fn label(self) -> &'static str {
        match self {
            FrameAspect::Original => "Original",
            FrameAspect::Landscape => "16:9",
            FrameAspect::Portrait => "9:16",
            FrameAspect::Square => "1:1",
        }
    }

    /// Width divided by height for a fixed frame shape.
    pub fn ratio(self) -> Option<f32> {
        match self {
            FrameAspect::Original => None,
            FrameAspect::Landscape => Some(16.0 / 9.0),
            FrameAspect::Portrait => Some(9.0 / 16.0),
            FrameAspect::Square => Some(1.0),
        }
    }
}

fn default_saturation() -> f32 {
    1.0
}

/// Simple picture grade applied on export. `brightness` and `contrast` are -1..1 (0 is neutral);
/// `saturation` is 0..2 (1 is neutral).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ColourAdjust {
    #[serde(default)]
    pub brightness: f32,
    #[serde(default)]
    pub contrast: f32,
    #[serde(default = "default_saturation")]
    pub saturation: f32,
}

impl Default for ColourAdjust {
    fn default() -> Self {
        Self { brightness: 0.0, contrast: 0.0, saturation: 1.0 }
    }
}

impl ColourAdjust {
    pub fn is_neutral(&self) -> bool {
        self.brightness.abs() < 1e-4
            && self.contrast.abs() < 1e-4
            && (self.saturation - 1.0).abs() < 1e-4
    }
}

/// Preset look for burned-in captions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptionStyle {
    #[default]
    Classic,
    Boxed,
    Bold,
    LowerThird,
    Minimal,
    Highlight,
}

impl CaptionStyle {
    pub const ALL: [CaptionStyle; 6] = [
        CaptionStyle::Classic,
        CaptionStyle::Boxed,
        CaptionStyle::Bold,
        CaptionStyle::LowerThird,
        CaptionStyle::Minimal,
        CaptionStyle::Highlight,
    ];

    pub fn label(self) -> &'static str {
        match self {
            CaptionStyle::Classic => "Classic",
            CaptionStyle::Boxed => "Boxed",
            CaptionStyle::Bold => "Bold",
            CaptionStyle::LowerThird => "Lower third",
            CaptionStyle::Minimal => "Minimal",
            CaptionStyle::Highlight => "Highlight",
        }
    }
}

/// Clip-wide picture settings: fades, colour grade, captions and the output frame shape.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct ClipSettings {
    /// Seconds fading in from black at the start of the timeline.
    #[serde(default)]
    pub fade_in: f32,
    /// Seconds fading out to black at the end of the timeline.
    #[serde(default)]
    pub fade_out: f32,
    #[serde(default)]
    pub colour: ColourAdjust,
    #[serde(default)]
    pub aspect: FrameAspect,
    /// For a forced aspect, fill the bars with a blurred copy of the picture instead of black.
    #[serde(default)]
    pub background_blur: bool,
    #[serde(default)]
    pub caption_style: CaptionStyle,
}

/// Font family of a text overlay. The interface maps these to its own UI fonts and the exporter
/// maps them to matching system font files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextFont {
    #[default]
    Sans,
    Serif,
    Mono,
}

impl TextFont {
    pub const ALL: [TextFont; 3] = [TextFont::Sans, TextFont::Serif, TextFont::Mono];

    pub fn label(self) -> &'static str {
        match self {
            TextFont::Sans => "Sans",
            TextFont::Serif => "Serif",
            TextFont::Mono => "Mono",
        }
    }
}

fn default_text_weight() -> u32 {
    700
}

fn default_text_opacity() -> f32 {
    1.0
}

fn default_key_scale() -> f32 {
    1.0
}

/// One animation key for a text overlay. `at` is seconds after the overlay starts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextKeyframe {
    pub at: f64,
    pub x: f32,
    pub y: f32,
    #[serde(default = "default_key_scale")]
    pub scale: f32,
    #[serde(default = "default_text_opacity")]
    pub opacity: f32,
}

/// The interpolated position, size multiplier and opacity of a text overlay at one moment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextPose {
    pub x: f32,
    pub y: f32,
    pub scale: f32,
    pub opacity: f32,
}

/// A text overlay shown over the edited picture.
///
/// Geometry is normalised to the final picture: `x`/`y` are the centre of the text, `size` is
/// the font size as a fraction of the picture height. Times are timeline seconds after cuts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextOverlay {
    pub id: String,
    pub text: String,
    pub start: f64,
    pub end: f64,
    /// Persistent overlay layer/row. Overlays on one layer never overlap in time.
    #[serde(default)]
    pub layer: u16,
    #[serde(default = "default_text_x")]
    pub x: f32,
    #[serde(default = "default_text_y")]
    pub y: f32,
    #[serde(default = "default_text_size")]
    pub size: f32,
    #[serde(default = "default_text_color")]
    pub color: String,
    #[serde(default)]
    pub font: TextFont,
    #[serde(default = "default_text_weight")]
    pub weight: u32,
    #[serde(default = "default_text_outline")]
    pub outline: bool,
    #[serde(default = "default_text_opacity")]
    pub opacity: f32,
    /// Optional motion keys; empty keeps the static values above. `at` is relative to `start`.
    #[serde(default)]
    pub keyframes: Vec<TextKeyframe>,
}

fn default_text_x() -> f32 {
    0.5
}
fn default_text_y() -> f32 {
    0.72
}
fn default_text_size() -> f32 {
    0.085
}
fn default_text_color() -> String {
    "#ffffff".into()
}
fn default_text_outline() -> bool {
    true
}

impl TextOverlay {
    /// Whether the overlay is on screen at a timeline moment.
    pub fn active_at(&self, seconds: f64) -> bool {
        (self.start..self.end).contains(&seconds)
    }

    /// The pose at a timeline moment. With motion keys the values interpolate between the
    /// surrounding keys (clamped at the first and last key); without keys the static values
    /// above win.
    pub fn pose_at(&self, seconds: f64) -> TextPose {
        if self.keyframes.is_empty() {
            return TextPose { x: self.x, y: self.y, scale: 1.0, opacity: self.opacity };
        }
        let relative = (seconds - self.start).clamp(0.0, (self.end - self.start).max(0.0)) as f32;
        let mut previous: Option<&TextKeyframe> = None;
        let mut next: Option<&TextKeyframe> = None;
        for key in &self.keyframes {
            if key.at as f32 <= relative {
                if previous.is_none_or(|old| key.at >= old.at) {
                    previous = Some(key);
                }
            } else if next.is_none_or(|old| key.at <= old.at) {
                next = Some(key);
            }
        }
        match (previous, next) {
            (Some(a), Some(b)) if b.at > a.at => {
                let along =
                    ((relative - a.at as f32) / (b.at as f32 - a.at as f32)).clamp(0.0, 1.0);
                TextPose {
                    x: a.x + (b.x - a.x) * along,
                    y: a.y + (b.y - a.y) * along,
                    scale: (a.scale + (b.scale - a.scale) * along).max(0.1),
                    opacity: (a.opacity + (b.opacity - a.opacity) * along).clamp(0.0, 1.0),
                }
            }
            (Some(key), _) | (_, Some(key)) => {
                TextPose { x: key.x, y: key.y, scale: key.scale.max(0.1), opacity: key.opacity }
            }
            _ => TextPose { x: self.x, y: self.y, scale: 1.0, opacity: self.opacity },
        }
    }
}

/// What a non-text graphic overlay draws on the picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphicKind {
    #[default]
    Image,
    Sticker,
    Shape,
    BlurBox,
}

impl GraphicKind {
    pub const ALL: [GraphicKind; 4] =
        [GraphicKind::Image, GraphicKind::Sticker, GraphicKind::Shape, GraphicKind::BlurBox];

    pub fn label(self) -> &'static str {
        match self {
            GraphicKind::Image => "Image",
            GraphicKind::Sticker => "Sticker",
            GraphicKind::Shape => "Shape",
            GraphicKind::BlurBox => "Blur box",
        }
    }
}

/// Shape drawn by a [`GraphicKind::Shape`] overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShapeKind {
    #[default]
    Rectangle,
    Ellipse,
}

impl ShapeKind {
    pub const ALL: [ShapeKind; 2] = [ShapeKind::Rectangle, ShapeKind::Ellipse];

    pub fn label(self) -> &'static str {
        match self {
            ShapeKind::Rectangle => "Rectangle",
            ShapeKind::Ellipse => "Ellipse",
        }
    }
}

fn default_graphic_x() -> f32 {
    0.5
}
fn default_graphic_y() -> f32 {
    0.5
}
fn default_graphic_width() -> f32 {
    0.32
}
fn default_graphic_height() -> f32 {
    0.24
}
fn default_graphic_radius() -> f32 {
    0.12
}
fn default_blur_strength() -> f32 {
    20.0
}
fn default_sticker() -> String {
    "★".into()
}

/// A non-text graphic overlay: image, sticker, shape or blur box.
///
/// Geometry is normalised to the final picture: `x`/`y` are the centre, `width`/`height` are
/// fractions of the picture's dimensions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GraphicOverlay {
    pub id: String,
    pub kind: GraphicKind,
    pub start: f64,
    pub end: f64,
    /// Persistent overlay layer/row. Overlays on one layer never overlap in time.
    #[serde(default)]
    pub layer: u16,
    #[serde(default = "default_graphic_x")]
    pub x: f32,
    #[serde(default = "default_graphic_y")]
    pub y: f32,
    #[serde(default = "default_graphic_width")]
    pub width: f32,
    #[serde(default = "default_graphic_height")]
    pub height: f32,
    #[serde(default = "default_text_opacity")]
    pub opacity: f32,
    #[serde(default = "default_text_color")]
    pub color: String,
    #[serde(default)]
    pub shape: ShapeKind,
    /// Image file path for `GraphicKind::Image`.
    #[serde(default)]
    pub path: String,
    /// Symbol drawn for `GraphicKind::Sticker`.
    #[serde(default = "default_sticker")]
    pub sticker: String,
    /// Blur radius in pixels for `GraphicKind::BlurBox`.
    #[serde(default = "default_blur_strength")]
    pub blur: f32,
    /// Corner radius as a fraction of the shorter side for `ShapeKind::Rectangle`.
    #[serde(default = "default_graphic_radius")]
    pub radius: f32,
}

impl GraphicOverlay {
    /// Whether the overlay is on screen at a timeline moment.
    pub fn active_at(&self, seconds: f64) -> bool {
        (self.start..self.end).contains(&seconds)
    }
}

/// One caption cue shown at the bottom of the picture.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaptionCue {
    pub id: String,
    pub start: f64,
    pub end: f64,
    pub text: String,
    /// Persistent overlay layer/row. Overlays on one layer never overlap in time.
    #[serde(default)]
    pub layer: u16,
}

impl CaptionCue {
    pub fn active_at(&self, seconds: f64) -> bool {
        (self.start..self.end).contains(&seconds)
    }
}

/// The edit model of one clip.
///
/// The recording is never modified, the edits live next to it. The trim fields are the original
/// single-span model; when `segments` is non-empty it is the authoritative list of kept source
/// spans (already ordered, played back-to-back).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EditModel {
    pub clip_id: String,
    /// Trim interval in seconds, relative to the start of the clip.
    pub trim_start: f64,
    pub trim_end: f64,
    /// Per-track mute state shared by the viewer and the editor's Audio tab. Muted tracks
    /// are silent in preview and export; unmuted audio stays as recorded.
    pub tracks: Vec<TrackEdit>,
    /// Bumped on every change, so undo and redo can be ordered.
    pub version: u32,
    /// Split/kept spans of the recording, ordered along the timeline. Empty means the single
    /// span `trim_start..trim_end`.
    #[serde(default)]
    pub segments: Vec<EditSegment>,
    /// Library clip ids of extra sources referenced by segments (`source >= 1`).
    #[serde(default)]
    pub sources: Vec<String>,
    /// Clip-wide fades, colour grade and output frame shape.
    #[serde(default)]
    pub settings: ClipSettings,
    /// Text overlays on the timeline.
    #[serde(default)]
    pub texts: Vec<TextOverlay>,
    /// Non-text graphic overlays: images, stickers, shapes and blur boxes.
    #[serde(default)]
    pub graphics: Vec<GraphicOverlay>,
    /// Captions burned in at the bottom of the picture.
    #[serde(default)]
    pub captions: Vec<CaptionCue>,
    /// Markers on the timeline, in seconds.
    #[serde(default)]
    pub markers: Vec<f64>,
    /// True after the audio tracks have been detached from the video spans. While false,
    /// audio follows the video spans with only per-track mute state. Once detached, the
    /// independent clips in `audio_clips` drive preview and export.
    #[serde(default)]
    pub audio_detached: bool,
    /// Independent per-track audio clips used after Detach Audio.
    #[serde(default)]
    pub audio_clips: Vec<AudioClip>,
}

impl EditModel {
    /// The kept source spans, in timeline order.
    pub fn spans(&self) -> Vec<EditSegment> {
        if self.segments.is_empty() {
            vec![EditSegment::new(self.trim_start, self.trim_end)]
        } else {
            self.segments.clone()
        }
    }

    /// The video timeline length, including held gaps before spans.
    pub fn video_duration(&self) -> f64 {
        if self.segments.is_empty() {
            (self.trim_end - self.trim_start).max(0.0)
        } else {
            self.segments.iter().map(|span| span.gap_before.max(0.0) + span.length()).sum()
        }
    }

    /// The end of the last detached audio clip, or zero when audio is still linked.
    pub fn audio_end(&self) -> f64 {
        if !self.audio_detached {
            return 0.0;
        }
        self.audio_clips
            .iter()
            .map(|clip| clip.end)
            .filter(|end| end.is_finite())
            .fold(0.0, f64::max)
    }

    /// The length of the edited timeline: video spans plus any audio-only tail after detach.
    pub fn duration(&self) -> f64 {
        self.video_duration().max(self.audio_end())
    }

    /// Whether a timeline moment falls inside an empty gap rather than a kept span.
    pub fn gap_at(&self, seconds: f64) -> Option<usize> {
        if !seconds.is_finite() || seconds < 0.0 {
            return None;
        }
        let mut cursor = 0.0;
        let spans = self.spans();
        for (index, span) in spans.iter().enumerate() {
            let gap = span.gap_before.max(0.0);
            if seconds < cursor + gap {
                return Some(index);
            }
            cursor += gap + span.length();
            if seconds < cursor {
                return None;
            }
        }
        if self.duration() > cursor + 1e-6 && seconds >= cursor - 1e-9 {
            return Some(spans.len());
        }
        None
    }

    /// Keeps the legacy trim bounds in step with the kept spans. Call after changing segments.
    /// Using the span union keeps reverse and multi-source orders from producing empty bounds.
    pub fn sync_trim_bounds(&mut self) {
        if !self.segments.is_empty() {
            // Legacy trim bounds describe the primary recording, not extra appended sources.
            let primary: Vec<&EditSegment> =
                self.segments.iter().filter(|span| span.source == 0).collect();
            let bounds =
                if primary.is_empty() { self.segments.iter().collect::<Vec<_>>() } else { primary };
            self.trim_start =
                bounds.iter().map(|span| span.start).fold(f64::INFINITY, f64::min).max(0.0);
            self.trim_end = bounds.iter().map(|span| span.end).fold(f64::NEG_INFINITY, f64::max);
        }
    }

    /// Maps a timeline moment back to the source recording, clamping to the timeline bounds.
    pub fn timeline_to_source(&self, seconds: f64) -> Option<f64> {
        let spans = self.spans();
        let total = self.duration();
        if !seconds.is_finite() || total <= 0.0 {
            return spans.first().map(|span| span.source_at(0.0));
        }
        let seconds = seconds.clamp(0.0, total);
        if seconds >= total {
            return spans.last().map(|span| span.source_at(span.length()));
        }
        let mut cursor = 0.0;
        for span in &spans {
            cursor += span.gap_before.max(0.0);
            if seconds < cursor {
                return None;
            }
            let length = span.length();
            if seconds < cursor + length || (seconds - (cursor + length)).abs() < f64::EPSILON {
                return Some(span.source_at((seconds - cursor).clamp(0.0, length)));
            }
            cursor += length;
        }
        spans.last().map(|span| span.source_at(span.length()))
    }

    /// Maps a source moment into timeline seconds. Returns `None` when that moment was cut.
    pub fn source_to_timeline(&self, source: f64) -> Option<f64> {
        let mut cursor = 0.0;
        for span in self.spans() {
            cursor += span.gap_before.max(0.0);
            if let Some(local) = span.local_time(source) {
                return Some(cursor + local);
            }
            cursor += span.length();
        }
        None
    }
}

/// A standalone editor draft shown as its own card in the library.
///
/// Drafts keep their own id and timestamp while [`EditorDraft::edits`] still carries the id of
/// the primary source recording ([`EditorDraft::clip_id`]), so existing export and media lookup
/// continue to resolve the recording while the original clip stays untouched.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EditorDraft {
    pub draft_id: String,
    /// The source recording's clip id. Matches `edits.clip_id`.
    pub clip_id: String,
    pub created_at_unix: u64,
    pub updated_at_unix: u64,
    pub edits: EditModel,
}

/// One volume automation key for a recorded track. `at` is absolute timeline seconds.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AudioKeyframe {
    pub at: f64,
    #[serde(default = "default_audio_volume")]
    pub volume: f32,
}

/// Interpolated volume multiplier from a track's automation keys at a timeline moment.
/// Empty keys mean unity gain; before the first key and after the last key the nearest value holds.
pub fn audio_keyframe_gain(keys: &[AudioKeyframe], timeline_seconds: f64) -> f32 {
    if keys.is_empty() {
        return 1.0;
    }
    let value = |volume: f32| if volume.is_finite() { volume.clamp(0.0, 2.0) } else { 1.0 };
    let mut previous: Option<&AudioKeyframe> = None;
    let mut next: Option<&AudioKeyframe> = None;
    for key in keys {
        if !key.at.is_finite() {
            continue;
        }
        if key.at <= timeline_seconds {
            if previous.is_none_or(|old| key.at >= old.at) {
                previous = Some(key);
            }
        } else if next.is_none_or(|old| key.at <= old.at) {
            next = Some(key);
        }
    }
    match (previous, next) {
        (Some(a), Some(b)) if b.at > a.at => {
            let along = ((timeline_seconds - a.at) / (b.at - a.at)).clamp(0.0, 1.0) as f32;
            value(a.volume) + (value(b.volume) - value(a.volume)) * along
        }
        (Some(key), _) | (_, Some(key)) => value(key.volume),
        _ => 1.0,
    }
}

/// One audio track's post-record mix state: mute, level, channel fold and automation.
/// The viewer and the editor's Audio tab can change each track without touching the recording.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackEdit {
    /// Index of the stream inside the container.
    pub stream_index: u32,
    #[serde(default)]
    pub muted: bool,
    /// Linear track gain, `1.0` is unity and `2.0` is +200% (about +6 dB).
    #[serde(default = "default_audio_volume")]
    pub volume: f32,
    /// Fold left and right to mono in both ears for this track.
    #[serde(default)]
    pub mono: bool,
    /// Optional volume automation keys over the edited timeline.
    #[serde(default)]
    pub keyframes: Vec<AudioKeyframe>,
}

impl TrackEdit {
    /// An unmuted, unity-gain stereo track with no automation.
    pub fn neutral(stream_index: u32) -> Self {
        Self {
            stream_index,
            muted: false,
            volume: default_audio_volume(),
            mono: false,
            keyframes: Vec::new(),
        }
    }

    /// Effective linear track gain before clip-level envelopes: mute, base volume, then
    /// automation keys.
    pub fn gain_at(&self, timeline_seconds: f64) -> f32 {
        if self.muted {
            return 0.0;
        }
        let volume = if self.volume.is_finite() { self.volume.clamp(0.0, 2.0) } else { 1.0 };
        volume * audio_keyframe_gain(&self.keyframes, timeline_seconds)
    }
}

fn default_audio_speed() -> f64 {
    1.0
}

/// One independent audio clip on the editor timeline after Detach Audio.
///
/// The clip plays `source_start..source_end` from one source audio stream, optionally reversed
/// or at a constant speed, over the timeline interval `start..end`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioClip {
    pub id: String,
    /// Source index: 0 is the primary recording, 1.. indexes `EditModel::sources`.
    #[serde(default)]
    pub source: u16,
    /// Audio stream index inside the source container.
    pub stream_index: u32,
    /// Timeline interval in seconds.
    pub start: f64,
    pub end: f64,
    /// Source interval in seconds.
    #[serde(default)]
    pub source_start: f64,
    #[serde(default)]
    pub source_end: f64,
    #[serde(default = "default_audio_speed")]
    pub speed: f64,
    #[serde(default)]
    pub reverse: bool,
    /// Linear gain for this detached clip, `1.0` is unity.
    #[serde(default = "default_audio_volume")]
    pub volume: f32,
    /// Fade-in duration in timeline seconds.
    #[serde(default)]
    pub fade_in: f32,
    /// Fade-out duration in timeline seconds.
    #[serde(default)]
    pub fade_out: f32,
    /// Transition audio dip baked into this clip when audio was detached.
    #[serde(default)]
    pub transition_fade_in: f32,
    #[serde(default)]
    pub transition_fade_out: f32,
}

impl AudioClip {
    /// Creates a clip whose timeline length matches its source span and speed.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: impl Into<String>,
        source: u16,
        stream_index: u32,
        start: f64,
        source_start: f64,
        source_end: f64,
        speed: f64,
        reverse: bool,
    ) -> Self {
        let speed = if speed.is_finite() && speed > 0.0 { speed } else { 1.0 };
        let end = start + (source_end - source_start).max(0.0) / speed;
        Self {
            id: id.into(),
            source,
            stream_index,
            start,
            end,
            source_start,
            source_end,
            speed,
            reverse,
            volume: default_audio_volume(),
            fade_in: 0.0,
            fade_out: 0.0,
            transition_fade_in: 0.0,
            transition_fade_out: 0.0,
        }
    }

    /// Timeline length in seconds.
    pub fn duration(&self) -> f64 {
        (self.end - self.start).max(0.0)
    }

    /// Recomputes `end` from the source range and speed.
    pub fn sync_end(&mut self) {
        let speed = if self.speed.is_finite() && self.speed > 0.0 { self.speed } else { 1.0 };
        self.end = self.start + (self.source_end - self.source_start).max(0.0) / speed;
    }

    /// Maps a timeline-local moment into source seconds.
    pub fn source_at(&self, local: f64) -> f64 {
        let speed = if self.speed.is_finite() && self.speed > 0.0 { self.speed } else { 1.0 };
        let span = local.max(0.0) * speed;
        if self.reverse { self.source_end - span } else { self.source_start + span }
    }

    /// Whether a timeline moment lies inside this clip.
    pub fn contains(&self, seconds: f64) -> bool {
        (self.start..=self.end).contains(&seconds)
    }
}

/// How an edited clip is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportPreset {
    /// Re-encode for exact cuts and full quality.
    #[default]
    Exact,
    /// Stream-copy when the edit is a simple trim with no overlays or audio changes.
    Fast,
    /// Re-encode to fit a size cap for Discord.
    Discord,
}

impl ExportPreset {
    pub const ALL: [ExportPreset; 3] =
        [ExportPreset::Exact, ExportPreset::Fast, ExportPreset::Discord];

    pub fn label(self) -> &'static str {
        match self {
            ExportPreset::Exact => "Exact",
            ExportPreset::Fast => "Fast",
            ExportPreset::Discord => "Discord",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            ExportPreset::Exact => "Frame-exact MP4, full quality",
            ExportPreset::Fast => "Instant stream copy for simple trims",
            ExportPreset::Discord => "Fits Discord's upload limit",
        }
    }
}

/// Output resolution limit for an export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportResolution {
    #[default]
    Source,
    P2160,
    P1440,
    P1080,
    P720,
}

impl ExportResolution {
    pub const ALL: [ExportResolution; 5] = [
        ExportResolution::Source,
        ExportResolution::P2160,
        ExportResolution::P1440,
        ExportResolution::P1080,
        ExportResolution::P720,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ExportResolution::Source => "Source",
            ExportResolution::P2160 => "4K",
            ExportResolution::P1440 => "1440p",
            ExportResolution::P1080 => "1080p",
            ExportResolution::P720 => "720p",
        }
    }

    /// Longest side cap in pixels, if any.
    pub fn max_side(self) -> Option<u32> {
        match self {
            ExportResolution::Source => None,
            ExportResolution::P2160 => Some(3840),
            ExportResolution::P1440 => Some(2560),
            ExportResolution::P1080 => Some(1920),
            ExportResolution::P720 => Some(1280),
        }
    }
}

/// Output frame-rate option. `Source` keeps the effective rate of the edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFps {
    #[default]
    Source,
    Fps30,
    Fps60,
}

impl ExportFps {
    pub const ALL: [ExportFps; 3] = [ExportFps::Source, ExportFps::Fps30, ExportFps::Fps60];

    pub fn label(self) -> &'static str {
        match self {
            ExportFps::Source => "Source",
            ExportFps::Fps30 => "30 fps",
            ExportFps::Fps60 => "60 fps",
        }
    }

    pub fn value(self) -> Option<u32> {
        match self {
            ExportFps::Source => None,
            ExportFps::Fps30 => Some(30),
            ExportFps::Fps60 => Some(60),
        }
    }
}

/// Where an edited clip lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportDestination {
    /// Add the exported file to the library as a new clip.
    #[default]
    Library,
    /// Write beside the source clip in its `Exports` folder.
    ExportsFolder,
}

/// File format of an exported edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    #[default]
    Mp4,
    Gif,
}

impl ExportFormat {
    pub const ALL: [ExportFormat; 2] = [ExportFormat::Mp4, ExportFormat::Gif];

    pub fn label(self) -> &'static str {
        match self {
            ExportFormat::Mp4 => "MP4",
            ExportFormat::Gif => "GIF",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            ExportFormat::Mp4 => "mp4",
            ExportFormat::Gif => "gif",
        }
    }
}

/// Options for writing an edited clip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportOptions {
    #[serde(default)]
    pub preset: ExportPreset,
    #[serde(default)]
    pub resolution: ExportResolution,
    #[serde(default)]
    pub fps: ExportFps,
    /// Output quality from 0 (smaller file) to 100 (best quality).
    #[serde(default = "default_export_quality")]
    pub quality: u8,
    #[serde(default)]
    pub destination: ExportDestination,
    #[serde(default)]
    pub format: ExportFormat,
    /// Size cap in megabytes for the Discord preset. Zero means 20 MB.
    #[serde(default)]
    pub max_size_mb: u32,
}

fn default_export_quality() -> u8 {
    70
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            preset: ExportPreset::Exact,
            resolution: ExportResolution::Source,
            fps: ExportFps::Source,
            quality: default_export_quality(),
            destination: ExportDestination::Library,
            format: ExportFormat::Mp4,
            max_size_mb: 20,
        }
    }
}

/// A prepared audio track used for playback and export.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreparedTrack {
    pub stream_index: u32,
    pub label: String,
    /// The extracted audio file the player reads.
    pub audio_path: String,
    pub duration_seconds: f64,
    /// Most negative full-scale sample (-1..0) per summary bucket across the source duration.
    /// Starts at zero so every column stays anchored to the waveform baseline.
    #[serde(default)]
    pub min: Vec<f32>,
    /// Most positive full-scale sample (0..1) per summary bucket across the source duration.
    #[serde(default)]
    pub max: Vec<f32>,
    /// Full-scale RMS envelope (0..1) matching `min`/`max`, drawn as the bright inner waveform.
    #[serde(default)]
    pub rms: Vec<f32>,
}

/// Everything the editor needs to open one clip.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreparedClip {
    pub clip_id: String,
    pub path: String,
    pub duration_seconds: f64,
    pub width: u32,
    pub height: u32,
    pub tracks: Vec<PreparedTrack>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct JobStatus {
    pub running: bool,
    pub progress: f64,
    pub error: Option<String>,
    pub output: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DesktopStatus {
    pub shortcut_disabled: bool,
    pub shortcut_error: Option<String>,
    pub shortcut_pending: bool,
    /// Every configured save key, primary first. Empty on an installation that has never
    /// registered one (the interface then shows the default key).
    pub shortcuts: Vec<SaveShortcut>,
    pub tray: bool,
    pub notifications: bool,
    pub notification_error: Option<String>,
    /// Play a short success or failure tone when a replay save finishes.
    pub save_sound: bool,
    /// Start the background recorder and tray at desktop login.
    pub autostart: bool,
    /// Why the last autostart change failed, kept until a later change succeeds. It is a
    /// reported limitation, not a startup failure.
    pub autostart_error: Option<String>,
    pub quitting: bool,
}

impl Default for DesktopStatus {
    fn default() -> Self {
        Self {
            shortcut_disabled: false,
            shortcut_error: None,
            shortcut_pending: false,
            shortcuts: Vec::new(),
            tray: false,
            notifications: false,
            notification_error: None,
            save_sound: true,
            autostart: false,
            autostart_error: None,
            quitting: false,
        }
    }
}

/// Which release channel a build follows.
///
/// The channel selects one release from the feed. It never changes what the application does at
/// runtime; a switch only changes which release a later check reports.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum UpdateChannel {
    /// Tagged, user-facing releases.
    #[default]
    Stable,
    /// Builds that follow the development feed.
    Dev,
}

impl UpdateChannel {
    /// Every channel, in the order the interface shows them.
    pub const ALL: [Self; 2] = [Self::Stable, Self::Dev];

    /// The persisted and wire name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Dev => "dev",
        }
    }

    /// The short label a person sees.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Stable => "Stable",
            Self::Dev => "Dev",
        }
    }
}

/// A newer release found in the update feed.
///
/// Notify-only: the URL is shown to the person; Laqtah never downloads or installs it itself.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateInfo {
    /// Normalized release version, without a leading `v`.
    pub version: String,
    /// The HTTPS release page or artifact to open.
    pub url: String,
    /// Plain-text release notes from the manifest.
    pub notes: String,
    /// Optional page with the full release or dev notes.
    pub notes_url: String,
    /// Dev-channel changes between the running build and this release.
    pub changes: Vec<UpdateChange>,
}

impl UpdateInfo {
    /// The full notes page, only when `notes_url` is a human HTTPS page.
    ///
    /// Dev channel notes live in a `.json` feed read by the updater. Opening that file in a
    /// browser is not a useful "full notes" action, so it keeps the normal Update button only.
    pub fn full_notes_url(&self) -> Option<&str> {
        let url = self.notes_url.trim();
        if !url.starts_with("https://") {
            return None;
        }
        let path = url.split(['?', '#']).next().unwrap_or(url);
        if path.to_ascii_lowercase().ends_with(".json") {
            return None;
        }
        Some(url)
    }
}

/// One user-facing change in a dev release.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateChange {
    /// Short title, already stripped of conventional-commit prefixes.
    pub title: String,
    /// HTTPS pull-request or commit link.
    pub url: String,
}

/// Notify-only updater state shown in Settings → Environment.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateStatus {
    /// This build's version, without a leading `v`.
    pub version: String,
    /// The release notes bundled with this build, in Markdown.
    pub release_notes: String,
    /// Which release channel this build follows.
    pub channel: UpdateChannel,
    /// Whether automatic checks are enabled.
    pub enabled: bool,
    /// Seconds since the Unix epoch of the last check attempt.
    pub last_check_unix: Option<u64>,
    /// The version the person chose to skip.
    pub skipped_version: Option<String>,
    /// A newer release found by the last check, if any.
    pub available: Option<UpdateInfo>,
    /// The last check error, kept until a later check succeeds.
    pub error: Option<String>,
}

impl DesktopStatus {
    /// The active list in interface order, primary first.
    pub fn shortcut_list(&self) -> Vec<SaveShortcut> {
        let mut list = self.shortcuts.clone();
        list.sort_by_key(|shortcut| !shortcut.is_primary());
        list
    }

    /// The full-buffer primary key, when one is configured.
    pub fn primary_shortcut(&self) -> Option<&SaveShortcut> {
        self.shortcuts.iter().find(|shortcut| shortcut.is_primary())
    }

    /// Replaces the list in primary-first order.
    pub fn set_shortcuts(&mut self, mut shortcuts: Vec<SaveShortcut>) {
        shortcuts.sort_by_key(|shortcut| !shortcut.is_primary());
        self.shortcuts = shortcuts;
    }
}

/// A command sent to the controller.
/// Persistent preferences for the next recording session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordingDefaults {
    pub capture: CaptureSettings,
    pub auto_record: bool,
    /// How much of the replay buffer the Save button, the global shortcut and the tray save
    /// by default. `None` saves the full buffer.
    #[serde(default)]
    pub save_seconds: Option<u32>,
}

/// A single change to shared window and tray preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "field", content = "value", rename_all = "snake_case")]
pub enum RecordingChange {
    Target(String),
    /// Choose between the replay buffer and one continuous full-session file.
    CaptureMode(CaptureMode),
    Quality(Quality),
    /// A named quality preset: resolution, frame rate and video bitrate change together, so a
    /// single acknowledged change always leaves a coherent recording configuration.
    QualityPreset {
        quality: Quality,
        bitrate_kbps: u32,
    },
    Codec(VideoCodec),
    Encoder(VideoEncoder),
    ReplaySeconds(u32),
    /// Where the replay ring should be kept. `Auto` is resolved when a session starts.
    ReplayStorage(ReplayStorage),
    VideoBitrate(u32),
    AudioSource {
        id: String,
        enabled: bool,
    },
    /// The per-source capture level, in percent. Applies while a capture is running.
    AudioVolume {
        id: String,
        percent: u8,
    },
    /// Downmix the selected microphone tracks to one channel when the clip is saved.
    MicMono(bool),
    CompatibilityMix(bool),
    /// Per-track audio bitrate for future recordings, in kbps.
    AudioBitrate(u32),
    AutoRecord(bool),
    /// The default clip length the Save button, shortcut and tray use. `None` means the full
    /// available buffer. Replay mode only; a full session always writes until Stop.
    SaveSeconds(Option<u32>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum Command {
    /// What the engine can do here.
    Capabilities,
    GetRecordingDefaults,
    ChangeRecordingDefaults {
        change: RecordingChange,
    },
    /// The current recorder state.
    Status,
    /// Start a capture session, replacing a running one.
    StartCapture {
        settings: CaptureSettings,
    },
    /// Start with the latest shared window/tray defaults, never the last session's settings.
    StartConfiguredCapture,
    /// Stop the capture session and release the engine.
    StopCapture,
    /// Save the replay buffer.
    SaveClip {
        request: SaveRequest,
    },
    /// A short-lived microphone input level for the settings test meter.
    ///
    /// The controller keeps the audio-server capture behind this command and returns the
    /// smoothed 0–100 level without blocking the request loop. The meter stops again when the
    /// interface stops polling it.
    MicLevel {
        id: String,
    },
    /// The clips in the library.
    ListClips,
    /// Soft-delete a clip. This is an explicit action of the user and can be undone with
    /// [`Command::RestoreClip`].
    DeleteClip {
        clip_id: String,
    },
    /// Restore a soft-deleted clip with its edits, drafts, covers and favorite metadata.
    RestoreClip {
        clip_id: String,
    },
    /// Read a clip's saved edit model without preparing tracks or waveforms.
    ClipEdits {
        clip_id: String,
    },
    /// Prepare one clip for the editor.
    OpenClip {
        clip_id: String,
    },
    /// Prepare one clip's playback audio for the viewer: cached WAV tracks without waveforms.
    PrepareClipPlayback {
        clip_id: String,
    },
    /// Prepare an extra editor source clip with cached WAV tracks and waveform peaks.
    PrepareEditorSource {
        clip_id: String,
    },
    /// Export the edited clip.
    ExportClip {
        edits: EditModel,
    },
    /// Export an edited clip with preset, resolution and destination options.
    ExportProject {
        edits: EditModel,
        options: ExportOptions,
    },
    /// Save a trimmed copy of a clip as a new library clip.
    SaveClipCopy {
        edits: EditModel,
    },
    /// Rewrite a clip's own video file with its trimmed result.
    UpdateClipTrim {
        edits: EditModel,
    },
    JobStatus,
    CancelJob,
    DesktopStatus,
    /// Read the notify-only updater state without contacting the feed.
    UpdateStatus,
    /// Check the built-in feed now. Ignored unless the recorder is idle.
    CheckForUpdates,
    /// Remember one version the person does not want to be notified about.
    SkipUpdate {
        version: String,
    },
    /// Set the persisted update channel and whether automatic checks are enabled.
    SetUpdateSettings {
        enabled: bool,
        #[serde(default)]
        channel: UpdateChannel,
    },
    ConfigureShortcut,
    /// Add or update one save key. `seconds: None` replaces the primary full-buffer key.
    BindShortcut {
        preferred_trigger: String,
        #[serde(default)]
        seconds: Option<u32>,
    },
    /// Remove one configured save key, matched without regard to case.
    RemoveShortcut {
        trigger: String,
    },
    /// Remove every configured save key and stop listening for them.
    ClearShortcuts,
    DisableShortcut,
    /// Play a short success or failure tone when a replay save finishes.
    SetSaveSound {
        enabled: bool,
    },
    /// Start the background recorder and tray at desktop login through the platform's per-user
    /// mechanism. The interface is never started by this entry.
    SetAutostart {
        enabled: bool,
    },
    LibraryRoot,
    SetLibrary {
        root: String,
    },
    SetStorageLimit {
        gigabytes: u32,
    },
    /// Days trashed clips and drafts are kept before permanent deletion. Zero disables purge.
    SetTrashRetentionDays {
        days: u32,
    },
    Thumbnail {
        clip_id: String,
    },
    /// Star or unstar a clip; starred clips survive automatic cleanup.
    SetFavorite {
        clip_id: String,
        favorite: bool,
    },
    /// Three stills of a clip for the hover preview of the grid.
    ClipShots {
        clip_id: String,
    },
    /// Make the frame at `seconds` the displayed cover of a clip.
    SetCover {
        clip_id: String,
        seconds: f64,
    },
    /// Stitch several clips of the same shape into one file.
    ExportMontage {
        clip_ids: Vec<String>,
    },
    /// Quit the whole application, including the window, capture and owned media helpers.
    Shutdown,
}

/// A reply to a command.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub enum Reply {
    RecordingDefaults {
        defaults: RecordingDefaults,
    },
    Capabilities {
        capabilities: Capabilities,
    },
    Status {
        state: CaptureState,
    },
    Started {
        state: CaptureState,
    },
    Stopped,
    Saved {
        result: SaveResult,
    },
    /// A full session stopped cleanly and its finished file was added to the library.
    SessionSaved {
        result: SaveResult,
    },
    /// The current microphone test level, 0–100, or the reason no meter could start.
    MicLevel {
        level: u8,
        #[serde(default)]
        reason: Option<String>,
    },
    Clips {
        clips: Vec<ClipSummary>,
    },
    Deleted {
        clip_id: String,
    },
    /// A soft-deleted clip that was restored to the library.
    Restored {
        clip: ClipSummary,
    },
    ClipEdits {
        clip_id: String,
        edits: EditModel,
    },
    ClipPrepared {
        clip: PreparedClip,
    },
    /// Independent playback tracks for the viewer, with cached waveform peaks.
    ClipPlayback {
        clip: PreparedClip,
    },
    Exported {
        path: String,
        duration_seconds: f64,
    },
    /// A trimmed copy saved as a new clip in the library.
    ClipCreated {
        clip: ClipSummary,
    },
    /// An existing clip whose video file was rewritten with the trimmed result.
    ClipUpdated {
        clip: ClipSummary,
    },
    Error {
        message: String,
    },
    Job {
        status: JobStatus,
    },
    Desktop {
        status: DesktopStatus,
    },
    UpdateStatus {
        status: UpdateStatus,
    },
    Library {
        root: String,
        used_bytes: Option<u64>,
        free_bytes: Option<u64>,
        /// The configured library limit. Zero means unlimited.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit_bytes: Option<u64>,
        /// How many days trashed clips and drafts are kept. Zero keeps them indefinitely.
        #[serde(default = "default_trash_retention_days")]
        trash_retention_days: u32,
    },
    Thumbnail {
        clip_id: String,
        path: String,
    },
    /// The hover stills of one clip, every frame after the thumbnail.
    Shots {
        clip_id: String,
        paths: Vec<String>,
    },
}

/// An event pushed by the controller.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// The recorder state changed; boxed, so pushing an event stays cheap.
    StateChanged {
        state: Box<CaptureState>,
    },
    Saved {
        result: SaveResult,
    },
    Error {
        message: String,
    },
}

#[cfg(test)]
mod capture_mode_tests {
    use super::*;

    #[test]
    fn modes_round_trip_and_keep_their_stable_tokens() {
        assert_eq!(serde_json::to_value(CaptureMode::Replay).unwrap(), "replay");
        assert_eq!(serde_json::to_value(CaptureMode::Session).unwrap(), "session");
        assert_eq!(
            serde_json::to_value(RecordingChange::CaptureMode(CaptureMode::Session)).unwrap(),
            serde_json::json!({"field": "capture_mode", "value": "session"})
        );
        assert_eq!(CaptureMode::from_token("session"), Some(CaptureMode::Session));
        assert_eq!(CaptureMode::from_token("replay"), Some(CaptureMode::Replay));
        assert_eq!(CaptureMode::Session.label(), "Full session (records until you stop)");
        assert!(CaptureMode::Session.is_session());
        assert!(!CaptureMode::Replay.is_session());

        let settings = CaptureSettings { mode: CaptureMode::Session, ..Default::default() };
        let restored: CaptureSettings =
            serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        assert_eq!(restored.mode, CaptureMode::Session);
    }

    #[test]
    fn old_capability_reports_do_not_claim_session_recording() {
        let mut json = serde_json::to_value(Capabilities::default()).unwrap();
        json.as_object_mut().unwrap().remove("supports_session_recording");
        let capabilities: Capabilities = serde_json::from_value(json).unwrap();
        assert!(!capabilities.supports_session_recording);
    }

    #[test]
    fn a_session_status_is_a_distinct_wire_value() {
        assert_eq!(serde_json::to_value(CaptureStatus::Recording).unwrap(), "recording");
        let state = CaptureState {
            status: CaptureStatus::Recording,
            mode: CaptureMode::Session,
            settings: None,
            buffer_seconds: 0,
            available_seconds_estimate: 0,
            started_at_unix: Some(1),
            last_saved: None,
            error: None,
            detected_game: None,
        };
        let restored: CaptureState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert_eq!(restored.mode, CaptureMode::Session);
        assert_eq!(restored.status, CaptureStatus::Recording);
    }

    #[test]
    fn a_session_hour_is_estimated_from_the_configured_bitrates() {
        let settings = CaptureSettings {
            audio_source_ids: vec!["one".into(), "two".into()],
            video_bitrate_kbps: 15_000,
            audio_bitrate_kbps: 160,
            ..Default::default()
        };
        // (15000 + 320) kbps for 3600 seconds = 6,894 MB.
        assert!((settings.session_hour_megabytes() - 6894.0).abs() < 0.001);
        const { assert!(CaptureSettings::SESSION_MIN_DISK_MB >= 2048.0) };
    }
}

#[cfg(test)]
mod audio_settings_tests {
    use super::*;
    #[test]
    fn the_mono_input_change_round_trips_and_is_off_by_default() {
        assert!(!CaptureSettings::default().mic_mono);
        assert_eq!(
            serde_json::to_value(RecordingChange::MicMono(true)).unwrap(),
            serde_json::json!({"field": "mic_mono", "value": true})
        );
        let settings = CaptureSettings { mic_mono: true, ..Default::default() };
        let restored: CaptureSettings =
            serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        assert!(restored.mic_mono);
    }

    #[test]
    fn the_mic_level_command_and_reply_have_a_stable_wire_shape() {
        assert_eq!(
            serde_json::to_value(Command::MicLevel { id: "default_input".into() }).unwrap(),
            serde_json::json!({"command": "mic_level", "id": "default_input"})
        );
        assert_eq!(
            serde_json::to_value(Reply::MicLevel { level: 63, reason: None }).unwrap(),
            serde_json::json!({"reply": "mic_level", "level": 63, "reason": null})
        );
        let reply: Reply = serde_json::from_value(serde_json::json!({
            "reply": "mic_level",
            "level": 0,
            "reason": "parec is not installed"
        }))
        .unwrap();
        assert!(matches!(
            reply,
            Reply::MicLevel { level: 0, reason: Some(reason) } if reason.contains("parec")
        ));
    }

    #[test]
    fn per_source_volumes_round_trip_and_clamp_to_the_interface_range() {
        let mut settings = CaptureSettings::default();
        settings.set_audio_volume("default_input", 85);
        settings.set_audio_volume("app:Game", 200);
        let json = serde_json::to_string(&settings).unwrap();
        let restored: CaptureSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.audio_volume("default_input"), 85);
        assert_eq!(restored.audio_volume("app:Game"), AudioVolume::MAX_PERCENT);
        assert_eq!(restored.audio_volume("default_output"), 100);
        assert_eq!(restored.audio_volumes.len(), 2);
    }

    #[test]
    fn a_compatibility_mix_is_counted_in_the_payload_but_not_duplicated_for_one_source() {
        let mut settings = CaptureSettings {
            audio_source_ids: vec!["one".into(), "two".into()],
            ..Default::default()
        };
        let before = settings.estimated_payload_megabytes();
        settings.audio_mix_first = true;
        assert_eq!(settings.audio_track_count(), 3);
        assert!((settings.estimated_payload_megabytes() - before - 6.0).abs() < 0.001);
        settings.audio_source_ids.pop();
        assert!(!settings.has_compatibility_mix());
        assert_eq!(settings.audio_track_count(), 1);
    }

    #[test]
    fn the_guarded_estimate_still_reports_the_encoded_payload_plus_headroom() {
        let mut settings = CaptureSettings {
            audio_source_ids: vec!["default_output".into(), "default_input".into()],
            ..Default::default()
        };
        assert_eq!(settings.audio_track_count(), 2);
        assert!((settings.estimated_payload_megabytes() - 574.5).abs() < 0.001);
        assert!((settings.estimated_guarded_megabytes() - 1692.25).abs() < 0.001);

        settings.replay_seconds = 600;
        assert!((settings.estimated_payload_megabytes() - 1149.0).abs() < 0.001);
        settings.video_bitrate_kbps = 50_000;
        settings.replay_seconds = 300;
        assert!((settings.estimated_payload_megabytes() - 1887.0).abs() < 0.001);
    }
}

#[cfg(test)]
mod replay_storage_tests {
    use super::*;

    fn five_track_capture(seconds: u32) -> CaptureSettings {
        CaptureSettings {
            quality: Quality { width: 1920, height: 1080, fps: 30 },
            audio_source_ids: (0..5).map(|index| format!("source-{index}")).collect(),
            replay_seconds: seconds,
            video_bitrate_kbps: 15_000,
            ..Default::default()
        }
    }

    fn machine(total_mb: u64, available_mb: u64, disk_free_mb: u64, disk: bool) -> MemoryInfo {
        MemoryInfo { total_mb, available_mb, disk_free_mb, disk_replay_supported: disk }
    }

    #[test]
    fn eight_gigabytes_choose_disk_for_a_ten_minute_five_track_replay() {
        let settings = five_track_capture(600);
        let policy = settings.replay_policy(&machine(8192, 5000, 50_000, true));
        assert!((policy.payload_mb - 1185.0).abs() < 0.001);
        assert!((policy.guarded_mb - 3218.5).abs() < 0.001);
        assert!((policy.ram_budget_mb - 2048.0).abs() < 0.001);
        assert!(!policy.fits_ram);
        assert!((policy.disk_need_mb - 1934.0).abs() < 0.001);
        assert_eq!(policy.resolve(ReplayStorage::Auto), Ok(ReplayStorage::Disk));
    }

    #[test]
    fn sixteen_and_thirty_two_gigabytes_choose_ram_for_the_same_replay() {
        let settings = five_track_capture(600);
        for total_mb in [16_384, 32_768] {
            let policy = settings.replay_policy(&machine(total_mb, 8192, 50_000, true));
            assert!((policy.ram_budget_mb - 4096.0).abs() < 0.001);
            assert!(policy.fits_ram);
            assert_eq!(policy.resolve(ReplayStorage::Auto), Ok(ReplayStorage::Ram));
        }
    }

    #[test]
    fn a_short_five_minute_replay_fits_ram_on_eight_gigabytes() {
        let settings = five_track_capture(300);
        let policy = settings.replay_policy(&machine(8192, 5000, 50_000, true));
        assert!((policy.guarded_mb - 1737.25).abs() < 0.001);
        assert!(policy.fits_ram);
        assert_eq!(policy.resolve(ReplayStorage::Auto), Ok(ReplayStorage::Ram));
    }

    #[test]
    fn ram_storage_names_the_guard_budget_and_free_ram() {
        let settings = five_track_capture(600);
        let error = settings
            .replay_policy(&machine(8192, 5000, 50_000, true))
            .resolve(ReplayStorage::Ram)
            .unwrap_err();
        assert!(error.contains("guarded estimate is 3218 MB"), "{error}");
        assert!(error.contains("RAM budget is 2048 MB"), "{error}");
        assert!(error.contains("5000 MB RAM is free"), "{error}");
        assert!(error.contains("Choose Disk storage"), "{error}");
    }

    #[test]
    fn disk_storage_requires_support_and_names_the_space_it_needs() {
        let settings = five_track_capture(600);
        let unsupported = settings
            .replay_policy(&machine(8192, 5000, 50_000, false))
            .resolve(ReplayStorage::Disk)
            .unwrap_err();
        assert!(unsupported.contains("RAM-only"), "{unsupported}");

        let low = settings
            .replay_policy(&machine(8192, 5000, 1000, true))
            .resolve(ReplayStorage::Disk)
            .unwrap_err();
        assert!(low.contains("needs about 1934 MB"), "{low}");
        assert!(low.contains("1000 MB is available"), "{low}");

        assert_eq!(
            settings.replay_policy(&machine(8192, 5000, 50_000, true)).resolve(ReplayStorage::Disk),
            Ok(ReplayStorage::Disk)
        );
    }

    #[test]
    fn auto_names_both_constraints_when_neither_mode_fits() {
        let settings = five_track_capture(600);
        let low_disk = settings
            .replay_policy(&machine(8192, 5000, 1000, true))
            .resolve(ReplayStorage::Auto)
            .unwrap_err();
        assert!(low_disk.contains("Auto replay storage cannot start"), "{low_disk}");
        assert!(low_disk.contains("RAM needs a guarded 3218 MB"), "{low_disk}");
        assert!(low_disk.contains("Disk needs about 1934 MB"), "{low_disk}");

        let no_disk = settings
            .replay_policy(&machine(8192, 5000, 50_000, false))
            .resolve(ReplayStorage::Auto)
            .unwrap_err();
        assert!(no_disk.contains("RAM needs a guarded 3218 MB"), "{no_disk}");
        assert!(no_disk.contains("Disk storage is unavailable"), "{no_disk}");
    }

    #[test]
    fn the_ram_budget_is_clamped_to_the_512_to_4096_megabyte_window() {
        let settings = five_track_capture(300);
        assert!(
            (settings.replay_policy(&machine(1024, 1024, 0, false)).ram_budget_mb - 512.0).abs()
                < 0.001
        );
        assert!(
            (settings.replay_policy(&machine(65_536, 65_536, 0, false)).ram_budget_mb - 4096.0)
                .abs()
                < 0.001
        );
        let max = settings.max_ram_replay_seconds(&machine(16_384, 8192, 0, false));
        assert!(max > 300, "a five minute replay fits a sixteen gigabyte machine");
    }

    #[test]
    fn replay_storage_and_the_change_round_trip() {
        assert_eq!(serde_json::to_value(ReplayStorage::Disk).unwrap(), "disk");
        assert_eq!(
            serde_json::to_value(RecordingChange::ReplayStorage(ReplayStorage::Disk)).unwrap(),
            serde_json::json!({"field": "replay_storage", "value": "disk"})
        );
        assert_eq!(ReplayStorage::from_token("ram"), Some(ReplayStorage::Ram));
        assert_eq!(ReplayStorage::Disk.label(), "Disk");
    }
}

#[cfg(test)]
mod video_settings_tests {
    use super::*;

    #[test]
    fn new_capture_settings_default_to_1080p30_h264_and_gpu() {
        let settings = CaptureSettings::default();
        assert_eq!(settings.quality, Quality { width: 1920, height: 1080, fps: 30 });
        assert_eq!(settings.video_bitrate_kbps, 15_000);
        assert_eq!(settings.codec, VideoCodec::H264);
        assert_eq!(settings.encoder, VideoEncoder::Gpu);
    }

    #[test]
    fn codecs_and_encoders_round_trip_with_their_engine_tokens() {
        assert_eq!(serde_json::to_value(VideoCodec::Hevc).unwrap(), "hevc");
        assert_eq!(serde_json::to_value(VideoEncoder::Gpu).unwrap(), "gpu");
        assert_eq!(
            serde_json::to_value(RecordingChange::Codec(VideoCodec::Av1)).unwrap(),
            serde_json::json!({"field": "codec", "value": "av1"})
        );
        assert_eq!(
            serde_json::to_value(RecordingChange::QualityPreset {
                quality: Quality { width: 1920, height: 1080, fps: 30 },
                bitrate_kbps: 15_000,
            })
            .unwrap(),
            serde_json::json!({
                "field": "quality_preset",
                "value": {
                    "quality": {"width": 1920, "height": 1080, "fps": 30},
                    "bitrate_kbps": 15000,
                },
            })
        );

        let mut settings = CaptureSettings {
            codec: VideoCodec::Av1,
            encoder: VideoEncoder::Cpu,
            ..Default::default()
        };
        let json = serde_json::to_string(&settings).unwrap();
        let restored: CaptureSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.codec, VideoCodec::Av1);
        assert_eq!(restored.encoder, VideoEncoder::Cpu);

        settings.codec = VideoCodec::Vp9;
        assert_eq!(settings.codec.gsr_token(), "vp9");
        assert_eq!(VideoCodec::from_gsr_token("hevc"), Some(VideoCodec::Hevc));
        assert_eq!(VideoEncoder::Gpu.gsr_token(), "gpu");
        assert_eq!(VideoEncoder::from_gsr_token("auto"), None);
        assert_eq!(VideoEncoder::from_gsr_token("gpu"), Some(VideoEncoder::Gpu));
        assert_eq!(VideoCodec::Hevc.label(), "H.265 (HEVC)");
        assert_eq!(VideoEncoder::Gpu.label(), "GPU");
    }
}

#[cfg(test)]
mod save_shortcut_tests {
    use super::*;

    #[test]
    fn a_save_shortcut_round_trips_with_and_without_a_length() {
        let primary = SaveShortcut::new("CTRL+SHIFT+F8", None);
        let clip = SaveShortcut::new("CTRL+SHIFT+F9", Some(30));
        assert_eq!(
            serde_json::to_value(&primary).unwrap(),
            serde_json::json!({"trigger": "CTRL+SHIFT+F8", "seconds": null})
        );
        assert_eq!(
            serde_json::to_value(&clip).unwrap(),
            serde_json::json!({"trigger": "CTRL+SHIFT+F9", "seconds": 30})
        );
        let restored: SaveShortcut =
            serde_json::from_str(&serde_json::to_string(&clip).unwrap()).unwrap();
        assert_eq!(restored, clip);
        assert!(primary.is_primary());
        assert!(!clip.is_primary());
    }

    #[test]
    fn the_primary_key_is_sorted_first() {
        let mut status = DesktopStatus::default();
        status.set_shortcuts(vec![
            SaveShortcut::new("CTRL+SHIFT+F9", Some(60)),
            SaveShortcut::new("CTRL+SHIFT+F8", None),
            SaveShortcut::new("CTRL+SHIFT+F10", Some(30)),
        ]);
        assert_eq!(
            status.shortcuts.iter().map(|s| s.seconds).collect::<Vec<_>>(),
            vec![None, Some(60), Some(30)]
        );
        assert_eq!(status.primary_shortcut().map(|s| s.trigger.as_str()), Some("CTRL+SHIFT+F8"));
    }

    #[test]
    fn shortcut_commands_round_trip_and_a_missing_length_is_the_primary_key() {
        let bind =
            Command::BindShortcut { preferred_trigger: "CTRL+SHIFT+F9".into(), seconds: Some(30) };
        assert_eq!(
            serde_json::to_value(&bind).unwrap(),
            serde_json::json!({
                "command": "bind_shortcut",
                "preferred_trigger": "CTRL+SHIFT+F9",
                "seconds": 30,
            })
        );
        let without_length: Command = serde_json::from_value(serde_json::json!({
            "command": "bind_shortcut",
            "preferred_trigger": "CTRL+SHIFT+F8",
        }))
        .unwrap();
        assert!(matches!(without_length, Command::BindShortcut { seconds: None, .. }));
        assert_eq!(
            serde_json::to_value(Command::RemoveShortcut { trigger: "CTRL+SHIFT+F9".into() })
                .unwrap(),
            serde_json::json!({"command": "remove_shortcut", "trigger": "CTRL+SHIFT+F9"})
        );
        assert_eq!(
            serde_json::to_value(Command::ClearShortcuts).unwrap(),
            serde_json::json!({"command": "clear_shortcuts"})
        );
    }

    #[test]
    fn shortcut_validation_rejects_empty_duplicates_are_case_insensitive_and_seconds_are_bounded() {
        assert!(SaveShortcut::new("", None).validate().is_err());
        assert!(SaveShortcut::new("CTRL+SHIFT+F8", Some(0)).validate().is_err());
        assert!(SaveShortcut::new("CTRL+SHIFT+F8", Some(3601)).validate().is_err());
        assert!(SaveShortcut::new("CTRL+SHIFT+F8", Some(30)).validate().is_ok());
        assert!(SaveShortcut::new("Ctrl+Shift+F8", None).same_trigger("CTRL+SHIFT+F8"));
    }
}

#[cfg(test)]
mod save_length_tests {
    use super::*;

    #[test]
    fn old_defaults_without_a_save_length_keep_the_full_buffer() {
        let mut json = serde_json::to_value(RecordingDefaults {
            capture: CaptureSettings::default(),
            auto_record: false,
            save_seconds: Some(30),
        })
        .unwrap();
        json.as_object_mut().unwrap().remove("save_seconds");
        let defaults: RecordingDefaults = serde_json::from_value(json).unwrap();
        assert_eq!(defaults.save_seconds, None);
    }

    #[test]
    fn a_save_length_change_round_trips_and_none_means_the_full_buffer() {
        assert_eq!(
            serde_json::to_value(RecordingChange::SaveSeconds(Some(60))).unwrap(),
            serde_json::json!({"field": "save_seconds", "value": 60})
        );
        assert_eq!(
            serde_json::to_value(RecordingChange::SaveSeconds(None)).unwrap(),
            serde_json::json!({"field": "save_seconds", "value": null})
        );
        let defaults = RecordingDefaults {
            capture: CaptureSettings::default(),
            auto_record: true,
            save_seconds: Some(120),
        };
        let restored: RecordingDefaults =
            serde_json::from_str(&serde_json::to_string(&defaults).unwrap()).unwrap();
        assert_eq!(restored.save_seconds, Some(120));
    }
}

#[derive(Debug, Clone)]
pub struct StreamInfo {
    pub index: u32,
    pub codec_type: String,
    pub codec_name: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub avg_frame_rate: Option<String>,
    pub channels: Option<u32>,
    pub sample_rate: Option<u32>,
    pub title: Option<String>,
    pub start_seconds: f64,
}

/// Everything needed to know about a probed media file.
#[derive(Debug, Clone)]
pub struct MediaInfo {
    pub format_name: String,
    pub duration_seconds: f64,
    pub size_bytes: u64,
    pub streams: Vec<StreamInfo>,
}

impl MediaInfo {
    pub fn video_streams(&self) -> Vec<&StreamInfo> {
        self.streams.iter().filter(|stream| stream.codec_type == "video").collect()
    }

    pub fn audio_streams(&self) -> Vec<&StreamInfo> {
        self.streams.iter().filter(|stream| stream.codec_type == "audio").collect()
    }
}

/// Summary produced by probing a clip for the library.
#[derive(Clone, Debug)]
pub struct ProbeSummary {
    pub duration_seconds: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f32,
    pub audio_labels: Vec<String>,
}

#[cfg(test)]
mod update_status_tests {
    use super::*;

    #[test]
    fn update_commands_have_stable_wire_shapes() {
        assert_eq!(
            serde_json::to_value(Command::CheckForUpdates).unwrap(),
            serde_json::json!({"command": "check_for_updates"})
        );
        assert_eq!(
            serde_json::to_value(Command::SkipUpdate { version: "1.2.3".into() }).unwrap(),
            serde_json::json!({"command": "skip_update", "version": "1.2.3"})
        );
        assert_eq!(
            serde_json::to_value(Command::SetUpdateSettings {
                enabled: true,
                channel: UpdateChannel::Dev,
            })
            .unwrap(),
            serde_json::json!({
                "command": "set_update_settings",
                "enabled": true,
                "channel": "dev"
            })
        );
        let reply = Reply::UpdateStatus {
            status: UpdateStatus {
                version: "0.1.0".into(),
                release_notes: "- First release".into(),
                channel: UpdateChannel::Stable,
                enabled: true,
                ..Default::default()
            },
        };
        let value = serde_json::to_value(&reply).unwrap();
        assert_eq!(value["reply"], "update_status");
        assert_eq!(value["status"]["channel"], "stable");
    }

    #[test]
    fn a_missing_update_channel_reads_as_stable() {
        let command: Command = serde_json::from_value(serde_json::json!({
            "command": "set_update_settings",
            "enabled": true
        }))
        .unwrap();
        assert!(matches!(
            command,
            Command::SetUpdateSettings { channel: UpdateChannel::Stable, .. }
        ));
        let status: UpdateStatus = serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!(status.channel, UpdateChannel::Stable);
        assert!(status.version.is_empty());
        assert!(status.release_notes.is_empty());
    }
}

#[cfg(test)]
mod desktop_preferences_tests {
    use super::*;

    #[test]
    fn save_sound_round_trips_and_is_on_by_default() {
        assert!(DesktopStatus::default().save_sound);
        let disabled = DesktopStatus { save_sound: false, ..Default::default() };
        let restored: DesktopStatus =
            serde_json::from_str(&serde_json::to_string(&disabled).unwrap()).unwrap();
        assert!(!restored.save_sound);
    }

    #[test]
    fn the_save_sound_command_has_a_stable_wire_shape() {
        assert_eq!(
            serde_json::to_value(Command::SetSaveSound { enabled: false }).unwrap(),
            serde_json::json!({"command": "set_save_sound", "enabled": false})
        );
        let command: Command = serde_json::from_value(
            serde_json::json!({"command": "set_save_sound", "enabled": true}),
        )
        .unwrap();
        assert!(matches!(command, Command::SetSaveSound { enabled: true }));
    }

    #[test]
    fn autostart_round_trips_and_is_off_by_default() {
        assert!(!DesktopStatus::default().autostart);
        assert!(DesktopStatus::default().autostart_error.is_none());

        let enabled = DesktopStatus { autostart: true, ..Default::default() };
        let restored: DesktopStatus =
            serde_json::from_str(&serde_json::to_string(&enabled).unwrap()).unwrap();
        assert!(restored.autostart);
    }

    #[test]
    fn the_autostart_command_has_a_stable_wire_shape() {
        assert_eq!(
            serde_json::to_value(Command::SetAutostart { enabled: true }).unwrap(),
            serde_json::json!({"command": "set_autostart", "enabled": true})
        );
        let command: Command = serde_json::from_value(
            serde_json::json!({"command": "set_autostart", "enabled": false}),
        )
        .unwrap();
        assert!(matches!(command, Command::SetAutostart { enabled: false }));
    }
}

#[cfg(test)]
mod update_notes_tests {
    use super::*;

    fn info(notes_url: &str) -> UpdateInfo {
        UpdateInfo { notes_url: notes_url.into(), ..Default::default() }
    }

    #[test]
    fn an_https_notes_page_is_offered_but_a_json_dev_notes_feed_is_not() {
        assert_eq!(
            info("https://github.com/its4lion/laqtah/releases/tag/v0.2.0").full_notes_url(),
            Some("https://github.com/its4lion/laqtah/releases/tag/v0.2.0")
        );
        assert_eq!(
            info("https://example.com/laqtah/notes").full_notes_url(),
            Some("https://example.com/laqtah/notes")
        );
        assert_eq!(info("https://example.com/dev-notes.json").full_notes_url(), None);
        assert_eq!(info("https://example.com/dev-notes.JSON?x=1").full_notes_url(), None);
        assert_eq!(info("http://example.com/laqtah/notes").full_notes_url(), None);
        assert_eq!(info("").full_notes_url(), None);
    }
}
