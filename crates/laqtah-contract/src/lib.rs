//! The recording contract.
//!
//! This is the single agreed vocabulary between the background controller, the CLI and the
//! desktop interface. It is deliberately independent of the capture engine: source ids are
//! opaque strings, friendly labels are presentation data, and nothing in here mentions GSR, WGC
//! or FFmpeg. The contract is versioned so an old client can be told that it is out of date.

use serde::{Deserialize, Serialize};

/// Version of the wire contract.
pub const CONTRACT_VERSION: u32 = 23;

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
/// file continuously from Start to Stop, like a full-game session recording. Old settings that
/// predate the field load as `Replay`.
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
/// [`Self::Disk`] before the engine opens. Old settings that predate the field load as `Auto`.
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
    /// The GPU encoder. The old `auto` settings value is accepted and read as GPU: the user
    /// chooses GPU or CPU explicitly, and a missing GPU encoder is an error, not a silent CPU
    /// fallback.
    #[default]
    #[serde(alias = "auto")]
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

    /// Reads a token produced by [`Self::gsr_token`], including the legacy `auto` value.
    pub fn from_gsr_token(token: &str) -> Option<Self> {
        match token {
            "auto" | "gpu" => Some(Self::Gpu),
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
    /// Whether this session fills a replay buffer or records until stopped. Old settings are a
    /// replay buffer.
    #[serde(default)]
    pub mode: CaptureMode,
    /// Add a first playback mix while retaining the independent tracks. Off for older settings.
    #[serde(default)]
    pub audio_mix_first: bool,
    /// Per-source capture levels. Old settings have no entries and record at 100%.
    #[serde(default)]
    pub audio_volumes: Vec<AudioVolume>,
    /// Downmix every selected microphone track to one channel when the clip is finalized.
    /// Old settings record the microphone as captured.
    #[serde(default)]
    pub mic_mono: bool,
    pub quality: Quality,
    /// Video codec of the saved replay. Old settings are H.264.
    #[serde(default)]
    pub codec: VideoCodec,
    /// Where the video encoder runs. Old settings let the engine choose.
    #[serde(default)]
    pub encoder: VideoEncoder,
    /// Length of the replay buffer, in seconds.
    pub replay_seconds: u32,
    /// Where the replay ring is kept. Old settings predate the field and load as `Auto`.
    /// Full session mode ignores this and always writes to disk.
    #[serde(default)]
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
    /// The capture mode of this state. Old states and stopped states default to Replay.
    #[serde(default)]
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

/// The edit model of one clip.
///
/// The recording is never modified, the edits live next to it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EditModel {
    pub clip_id: String,
    /// Trim interval in seconds, relative to the start of the clip.
    pub trim_start: f64,
    pub trim_end: f64,
    /// Per track gain and mute state.
    pub tracks: Vec<TrackEdit>,
    /// Whether the game audio is ducked while the microphone is loud.
    #[serde(default)]
    pub duck_under_mic: bool,
    /// Which track carries the microphone, for the ducking.
    #[serde(default)]
    pub duck_stream_index: u32,
    /// Bumped on every change, so undo and redo can be ordered.
    pub version: u32,
}

impl EditModel {
    /// The length of the trimmed interval.
    pub fn duration(&self) -> f64 {
        (self.trim_end - self.trim_start).max(0.0)
    }
}

/// The gain and mute state of one track.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackEdit {
    /// Index of the stream inside the container.
    pub stream_index: u32,
    /// Gain in decibels.
    pub gain_db: f64,
    pub muted: bool,
}

/// A prepared track for the editor: a browser friendly audio file plus its waveform peaks.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreparedTrack {
    pub stream_index: u32,
    pub label: String,
    /// The extracted audio file the webview plays.
    pub audio_path: String,
    /// The waveform peaks, as a list of `[min, max]` pairs per bucket.
    pub peaks: Vec<[f32; 2]>,
    pub peaks_per_second: f32,
    pub duration_seconds: f64,
    /// The kind of source that was recorded into this track, when it is known. This is
    /// how the editor knows which track is the microphone.
    #[serde(default)]
    pub source_kind: Option<AudioSourceKind>,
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
    /// The primary full-buffer trigger. Kept for older readers; mirrors the first entry of
    /// [`Self::shortcuts`] when that entry is the full-buffer key.
    pub shortcut: Option<String>,
    #[serde(default)]
    pub shortcut_disabled: bool,
    pub shortcut_error: Option<String>,
    #[serde(default)]
    pub shortcut_pending: bool,
    /// Every configured save key, primary first. Empty on an installation that has never
    /// registered one (the interface then shows the default key).
    #[serde(default)]
    pub shortcuts: Vec<SaveShortcut>,
    pub tray: bool,
    #[serde(default)]
    pub notifications: bool,
    #[serde(default)]
    pub notification_error: Option<String>,
    /// Play a short success or failure tone when a replay save finishes. Old controllers and
    /// old status snapshots did not have the field, so they read as enabled.
    #[serde(default = "save_sound_default")]
    pub save_sound: bool,
    /// Start the background recorder and tray at desktop login. Old controllers and old status
    /// snapshots did not have the field, so they read as off.
    #[serde(default)]
    pub autostart: bool,
    /// Why the last autostart change failed, kept until a later change succeeds. It is a
    /// reported limitation, not a startup failure.
    #[serde(default)]
    pub autostart_error: Option<String>,
    #[serde(default)]
    pub quitting: bool,
}

fn save_sound_default() -> bool {
    true
}

impl Default for DesktopStatus {
    fn default() -> Self {
        Self {
            shortcut: None,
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
    /// The configured manifest location. Empty means no feed.
    pub feed_url: String,
    /// Seconds since the Unix epoch of the last check attempt.
    pub last_check_unix: Option<u64>,
    /// The version the person chose to skip.
    pub skipped_version: Option<String>,
    /// A newer release found by the last check, if any.
    pub available: Option<UpdateInfo>,
    /// The last check error, kept until a later check succeeds.
    pub error: Option<String>,
}

impl UpdateStatus {
    /// Whether a feed is configured. Manual checks work even when automatic checks are off.
    pub fn configured(&self) -> bool {
        !self.feed_url.trim().is_empty()
    }
}

impl DesktopStatus {
    /// The active list in interface order. A status from an older controller carries only
    /// `shortcut`; that becomes the primary entry.
    pub fn shortcut_list(&self) -> Vec<SaveShortcut> {
        if !self.shortcuts.is_empty() {
            let mut list = self.shortcuts.clone();
            list.sort_by_key(|shortcut| !shortcut.is_primary());
            return list;
        }
        self.shortcut
            .as_deref()
            .map(str::trim)
            .filter(|trigger| !trigger.is_empty())
            .map(|trigger| vec![SaveShortcut::new(trigger, None)])
            .unwrap_or_default()
    }

    /// The full-buffer primary key, when one is configured.
    pub fn primary_shortcut(&self) -> Option<&SaveShortcut> {
        self.shortcuts.iter().find(|shortcut| shortcut.is_primary())
    }

    /// Replaces the list and mirrors its primary trigger for older readers.
    pub fn set_shortcuts(&mut self, mut shortcuts: Vec<SaveShortcut>) {
        shortcuts.sort_by_key(|shortcut| !shortcut.is_primary());
        self.shortcut = shortcuts
            .iter()
            .find(|shortcut| shortcut.is_primary())
            .map(|shortcut| shortcut.trigger.clone());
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
    /// Delete a clip. This is an explicit action of the user.
    DeleteClip {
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
    /// Export the edited clip.
    ExportClip {
        edits: EditModel,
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
    /// Check the configured feed now. Ignored unless the recorder is idle.
    CheckForUpdates,
    /// Remember one version the person does not want to be notified about.
    SkipUpdate {
        version: String,
    },
    /// Set the persisted update feed, channel and whether automatic checks are enabled.
    SetUpdateSettings {
        feed_url: String,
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
    ClipEdits {
        clip_id: String,
        edits: EditModel,
    },
    ClipPrepared {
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
    fn old_capture_settings_and_states_load_as_replay() {
        let mut json = serde_json::to_value(CaptureSettings::default()).unwrap();
        json.as_object_mut().unwrap().remove("mode");
        let settings: CaptureSettings = serde_json::from_value(json).unwrap();
        assert_eq!(settings.mode, CaptureMode::Replay);

        let mut state = serde_json::to_value(CaptureState {
            status: CaptureStatus::Stopped,
            mode: CaptureMode::Session,
            settings: None,
            buffer_seconds: 0,
            available_seconds_estimate: 0,
            started_at_unix: None,
            last_saved: None,
            error: None,
            detected_game: None,
        })
        .unwrap();
        state.as_object_mut().unwrap().remove("mode");
        let state: CaptureState = serde_json::from_value(state).unwrap();
        assert_eq!(state.mode, CaptureMode::Replay);

        assert_eq!(CaptureSettings::default().mode, CaptureMode::Replay);
        assert_eq!(CaptureMode::default(), CaptureMode::Replay);
    }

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
    fn old_capture_settings_do_not_enable_a_mix_or_an_extra_microphone() {
        let mut json = serde_json::to_value(CaptureSettings::default()).unwrap();
        json.as_object_mut().unwrap().remove("audio_mix_first");
        let settings: CaptureSettings = serde_json::from_value(json).unwrap();
        assert!(!settings.audio_mix_first);
        assert!(settings.audio_source_ids.is_empty());
    }

    #[test]
    fn old_capture_settings_default_every_source_to_full_volume_and_stereo_mic() {
        let mut json = serde_json::to_value(CaptureSettings::default()).unwrap();
        json.as_object_mut().unwrap().remove("audio_volumes");
        json.as_object_mut().unwrap().remove("mic_mono");
        let settings: CaptureSettings = serde_json::from_value(json).unwrap();
        assert!(settings.audio_volumes.is_empty());
        assert_eq!(settings.audio_volume("default_input"), 100);
        assert!(!settings.mic_mono, "old recordings keep the microphone as captured");
    }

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
    fn old_settings_load_as_auto_and_the_change_round_trips() {
        let mut json = serde_json::to_value(CaptureSettings::default()).unwrap();
        json.as_object_mut().unwrap().remove("replay_storage");
        let settings: CaptureSettings = serde_json::from_value(json).unwrap();
        assert_eq!(settings.replay_storage, ReplayStorage::Auto);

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
    fn old_capture_settings_without_codec_choices_stay_h264_and_gpu() {
        let mut json = serde_json::to_value(CaptureSettings::default()).unwrap();
        json.as_object_mut().unwrap().remove("codec");
        json.as_object_mut().unwrap().remove("encoder");
        let settings: CaptureSettings = serde_json::from_value(json).unwrap();
        assert_eq!(settings.codec, VideoCodec::H264);
        assert_eq!(settings.encoder, VideoEncoder::Gpu);
        let legacy: VideoEncoder = serde_json::from_str("\"auto\"").unwrap();
        assert_eq!(legacy, VideoEncoder::Gpu);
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
        assert_eq!(VideoEncoder::from_gsr_token("auto"), Some(VideoEncoder::Gpu));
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
    fn an_old_desktop_status_without_the_list_still_names_its_primary_key() {
        let old: DesktopStatus = serde_json::from_value(serde_json::json!({
            "shortcut": "CTRL+SHIFT+F8",
            "tray": true
        }))
        .unwrap();
        assert!(old.shortcuts.is_empty());
        assert_eq!(old.shortcut_list(), vec![SaveShortcut::new("CTRL+SHIFT+F8", None)]);
    }

    #[test]
    fn the_primary_key_is_mirrored_and_sorted_first() {
        let mut status = DesktopStatus::default();
        status.set_shortcuts(vec![
            SaveShortcut::new("CTRL+SHIFT+F9", Some(60)),
            SaveShortcut::new("CTRL+SHIFT+F8", None),
            SaveShortcut::new("CTRL+SHIFT+F10", Some(30)),
        ]);
        assert_eq!(status.shortcut.as_deref(), Some("CTRL+SHIFT+F8"));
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
    fn a_feed_is_configured_even_when_automatic_checks_are_off() {
        let status = UpdateStatus {
            enabled: false,
            feed_url: "https://example.com/laqtah.json".into(),
            ..Default::default()
        };
        assert!(status.configured());
        assert!(!UpdateStatus::default().configured());
        assert!(!UpdateStatus { enabled: true, ..Default::default() }.configured());
    }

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
                feed_url: "https://example.com/laqtah.json".into(),
                enabled: true,
                channel: UpdateChannel::Dev,
            })
            .unwrap(),
            serde_json::json!({
                "command": "set_update_settings",
                "feed_url": "https://example.com/laqtah.json",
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
                feed_url: "https://example.com/laqtah.json".into(),
                ..Default::default()
            },
        };
        let value = serde_json::to_value(&reply).unwrap();
        assert_eq!(value["reply"], "update_status");
        assert_eq!(value["status"]["feed_url"], "https://example.com/laqtah.json");
        assert_eq!(value["status"]["channel"], "stable");
    }

    #[test]
    fn a_missing_update_channel_reads_as_stable() {
        let command: Command = serde_json::from_value(serde_json::json!({
            "command": "set_update_settings",
            "feed_url": "https://example.com/laqtah.json",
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
    fn save_sound_is_on_by_default_and_old_statuses_read_as_enabled() {
        assert!(DesktopStatus::default().save_sound);
        let mut value = serde_json::to_value(DesktopStatus::default()).unwrap();
        value.as_object_mut().unwrap().remove("save_sound");
        let old: DesktopStatus = serde_json::from_value(value).unwrap();
        assert!(old.save_sound);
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
    fn autostart_is_off_by_default_and_old_statuses_read_as_off() {
        assert!(!DesktopStatus::default().autostart);
        assert!(DesktopStatus::default().autostart_error.is_none());
        let mut value = serde_json::to_value(DesktopStatus::default()).unwrap();
        value.as_object_mut().unwrap().remove("autostart");
        value.as_object_mut().unwrap().remove("autostart_error");
        let old: DesktopStatus = serde_json::from_value(value).unwrap();
        assert!(!old.autostart);
        assert!(old.autostart_error.is_none());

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
