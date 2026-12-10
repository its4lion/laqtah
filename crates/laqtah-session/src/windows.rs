//! Windows session compatibility surface.
//!
//! The Windows engine is in-process (`laqtah-engine`), so there is no GSR child process or
//! Unix socket to supervise. These types keep the controller and CLI compiling and return
//! explicit "not used on Windows" errors instead of pretending GSR exists.

use anyhow::{Context, Result, bail};
use laqtah_contract::{CaptureMode, ReplayStorage, VideoCodec, VideoEncoder};
use laqtah_ipc::ipc::GsrIpc;
use laqtah_storage::config::{CaptureConfig, Paths};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};

/// The binary that runs the Linux capture engine. Kept for API compatibility.
pub const GSR_BIN: &str = "gpu-screen-recorder";

/// An audio source that the engine can record.
#[derive(Debug, Clone)]
pub struct AudioDevice {
    pub id: String,
    pub label: String,
}

/// GSR device discovery is Linux-only; Windows uses the WASAPI helper in `laqtah-engine`.
pub fn list_audio_devices() -> Result<Vec<AudioDevice>> {
    bail!("gpu-screen-recorder is Linux-only; Windows uses the in-process WASAPI engine")
}

/// GSR/PipeWire application discovery is Linux-only.
pub fn list_audio_applications() -> Result<Vec<String>> {
    bail!("Application audio discovery is provided by Windows capabilities, not GSR")
}

/// The outcome of a `save-replay` request.
#[derive(Debug, Clone)]
pub struct SaveOutcome {
    pub path: PathBuf,
    pub reply_latency: Duration,
    pub requested_seconds: Option<u64>,
}

/// Memory usage of the supervised process, read from `/proc` on Linux.
#[derive(Debug, Clone, Copy)]
pub struct ProcessMemory {
    pub rss_kib: u64,
    pub peak_rss_kib: u64,
}

/// A running GSR replay session. Never constructed on Windows.
pub struct GsrProcess {
    config: CaptureConfig,
    log_dir: PathBuf,
}

impl GsrProcess {
    pub fn start(_config: CaptureConfig) -> Result<Self> {
        bail!("gpu-screen-recorder is Linux-only; use the in-process Windows engine")
    }

    pub fn wait_for_socket(&mut self, _timeout: Duration) -> Result<()> {
        bail!("The Windows engine has no GSR IPC socket")
    }

    pub fn socket_path(&self) -> &Path {
        &self.config.socket_path
    }

    pub fn log_tail(&self) -> String {
        "Gpu-screen-recorder is not used on Windows".to_string()
    }

    pub fn child_id(&self) -> u32 {
        0
    }

    pub fn config(&self) -> &CaptureConfig {
        &self.config
    }

    pub fn log_dir(&self) -> &Path {
        &self.log_dir
    }

    pub fn socket_mode(&self) -> Option<u32> {
        None
    }

    pub fn memory(&self) -> Option<ProcessMemory> {
        None
    }

    pub fn is_running(&mut self) -> bool {
        false
    }

    pub fn connect(&self) -> Result<GsrIpc> {
        bail!("The Windows engine has no GSR IPC socket")
    }

    pub fn save(&self, _seconds: Option<u64>) -> Result<SaveOutcome> {
        bail!("The Windows engine saves through the Recorder contract, not GSR IPC")
    }

    pub fn stop(&mut self) -> Result<()> {
        Ok(())
    }
}

/// State of a capture session that is shared between CLI invocations.
#[derive(Debug, Clone)]
pub struct SessionState {
    pub pid: u32,
    pub socket_path: PathBuf,
    pub started_at_unix: u64,
    pub config: CaptureConfig,
}

impl SessionState {
    fn to_json(&self) -> Value {
        json!({
            "pid": self.pid,
            "socket": self.socket_path.display().to_string(),
            "started_at_unix": self.started_at_unix,
            "config": {
                "capture_target": self.config.capture_target,
                "mode": self.config.mode.as_str(),
                "restore_portal_session": self.config.restore_portal_session,
                "width": self.config.width,
                "height": self.config.height,
                "fps": self.config.fps,
                "codec": self.config.codec.gsr_token(),
                "encoder": self.config.encoder.gsr_token(),
                "replay_seconds": self.config.replay_seconds,
                "replay_storage": self.config.replay_storage.as_str(),
                "video_bitrate_kbps": self.config.video_bitrate_kbps,
                "audio_bitrate_kbps": self.config.audio_bitrate_kbps,
                "audio_sources": self.config.audio_sources,
                "container": self.config.container,
                "audio_codec": self.config.audio_codec,
                "output_dir": self.config.output_dir.display().to_string(),
                "session_output_path": self.config.session_output_path.display().to_string(),
            }
        })
    }

    fn from_json(value: &Value) -> Result<Self> {
        let config = value.get("config").context("the capture state has no config section")?;
        let audio_sources = config
            .get("audio_sources")
            .and_then(Value::as_array)
            .map(|values| {
                values.iter().filter_map(Value::as_str).map(ToString::to_string).collect()
            })
            .unwrap_or_default();
        let socket_path = PathBuf::from(
            value
                .get("socket")
                .and_then(Value::as_str)
                .context("the capture state has no socket path")?,
        );
        Ok(Self {
            pid: value.get("pid").and_then(Value::as_u64).unwrap_or(0) as u32,
            socket_path: socket_path.clone(),
            started_at_unix: value.get("started_at_unix").and_then(Value::as_u64).unwrap_or(0),
            config: CaptureConfig {
                capture_target: config
                    .get("capture_target")
                    .and_then(Value::as_str)
                    .unwrap_or("DP-2")
                    .to_string(),
                mode: config
                    .get("mode")
                    .and_then(Value::as_str)
                    .and_then(CaptureMode::from_token)
                    .unwrap_or(CaptureMode::Replay),
                restore_portal_session: config
                    .get("restore_portal_session")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                width: config.get("width").and_then(Value::as_u64).unwrap_or(1920) as u32,
                height: config.get("height").and_then(Value::as_u64).unwrap_or(720) as u32,
                fps: config.get("fps").and_then(Value::as_u64).unwrap_or(30) as u32,
                codec: config
                    .get("codec")
                    .and_then(Value::as_str)
                    .and_then(VideoCodec::from_gsr_token)
                    .unwrap_or_default(),
                encoder: config
                    .get("encoder")
                    .and_then(Value::as_str)
                    .and_then(VideoEncoder::from_gsr_token)
                    .unwrap_or_default(),
                replay_seconds: config.get("replay_seconds").and_then(Value::as_u64).unwrap_or(300)
                    as u32,
                replay_storage: config
                    .get("replay_storage")
                    .and_then(Value::as_str)
                    .and_then(ReplayStorage::from_token)
                    .unwrap_or(ReplayStorage::Ram),
                video_bitrate_kbps: config
                    .get("video_bitrate_kbps")
                    .and_then(Value::as_u64)
                    .unwrap_or(15_000) as u32,
                audio_bitrate_kbps: config
                    .get("audio_bitrate_kbps")
                    .and_then(Value::as_u64)
                    .unwrap_or(160) as u32,
                audio_sources,
                container: config
                    .get("container")
                    .and_then(Value::as_str)
                    .unwrap_or("mp4")
                    .to_string(),
                audio_codec: config
                    .get("audio_codec")
                    .and_then(Value::as_str)
                    .unwrap_or("aac")
                    .to_string(),
                output_dir: PathBuf::from(
                    config.get("output_dir").and_then(Value::as_str).unwrap_or(""),
                ),
                session_output_path: PathBuf::from(
                    config.get("session_output_path").and_then(Value::as_str).unwrap_or(""),
                ),
                socket_path,
            },
        })
    }
}

/// Path of the file that holds the state of the running capture session.
pub fn state_file_path() -> Result<PathBuf> {
    Ok(Paths::runtime_dir()?.join("capture.json"))
}

pub fn write_state(state: &SessionState) -> Result<()> {
    let path = state_file_path()?;
    Paths::create_private_dir(path.parent().context("the state file has no parent directory")?)?;
    std::fs::write(&path, state.to_json().to_string())
        .with_context(|| format!("failed to write {}", path.display()))
}

pub fn read_state() -> Result<SessionState> {
    let path = state_file_path()?;
    let contents = std::fs::read_to_string(&path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    let value: Value = serde_json::from_str(&contents)
        .with_context(|| format!("failed to parse {}", path.display()))?;
    SessionState::from_json(&value)
}

pub fn clear_state() -> Result<()> {
    let path = state_file_path()?;
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    Ok(())
}

/// Whether a process with this id is still running.
pub fn process_is_running(pid: u32) -> bool {
    let Ok(process) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
    else {
        return false;
    };
    let mut code = 0u32;
    let result = unsafe { GetExitCodeProcess(process, &mut code) };
    let _ = unsafe { CloseHandle(process) };
    result.is_ok() && code == STILL_ACTIVE.0 as u32
}

pub fn save_via_socket(_socket_path: &Path, _seconds: Option<u64>) -> Result<SaveOutcome> {
    bail!("The Windows engine saves through the Recorder contract, not GSR IPC")
}

pub fn stop_via_socket(_socket_path: &Path) -> Result<()> {
    bail!("The Windows engine stops through the Recorder contract, not GSR IPC")
}

/// Seconds since the unix epoch.
pub fn unix_seconds() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|duration| duration.as_secs()).unwrap_or(0)
}

/// Kept private because Windows has no /proc-based sample loop.
pub fn _process_memory_placeholder() -> Option<ProcessMemory> {
    None
}
