//! Capture configuration and the standard OS locations the application uses.

use anyhow::{Context, Result};
use laqtah_contract::{CaptureMode, ReplayStorage, VideoCodec, VideoEncoder};
use std::path::{Path, PathBuf};

/// Default replay duration, in seconds.
pub const DEFAULT_REPLAY_SECONDS: u32 = 300;
/// Default capture resolution.
pub const DEFAULT_WIDTH: u32 = 1920;
/// Default capture height.
pub const DEFAULT_HEIGHT: u32 = 1080;
/// Default capture frame rate.
pub const DEFAULT_FPS: u32 = 30;
/// Default video bitrate for the RAM replay buffer, in kbps.
pub const DEFAULT_VIDEO_BITRATE_KBPS: u32 = 15_000;
/// Default audio bitrate per source track, in kbps.
pub const DEFAULT_AUDIO_BITRATE_KBPS: u32 = 160;

/// Everything needed to start a GSR replay or full-session capture.
#[derive(Debug, Clone)]
pub struct CaptureConfig {
    /// Capture target: a monitor name (`DP-2`), `portal`, `screen`, or a window id.
    pub capture_target: String,
    /// Replay buffer or one continuous session file.
    pub mode: CaptureMode,
    /// Reuse a previously granted portal session instead of prompting again.
    pub restore_portal_session: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Video codec of the saved replay.
    pub codec: VideoCodec,
    /// Where the video encoder runs; `Auto` omits the engine flag.
    pub encoder: VideoEncoder,
    /// Length of the replay buffer, in seconds.
    pub replay_seconds: u32,
    /// Where the replay ring lives. Auto is resolved by the controller before a session starts;
    /// a `CaptureConfig` handed to the engine always carries Ram or Disk.
    pub replay_storage: ReplayStorage,
    /// Constant video bitrate, in kbps. Constant bitrate keeps the buffer footprint predictable.
    pub video_bitrate_kbps: u32,
    /// Bitrate of every audio track, in kbps.
    pub audio_bitrate_kbps: u32,
    /// One GSR expression per recorded stream, optionally beginning with a compatibility mix.
    pub audio_sources: Vec<String>,
    /// Container of the saved replay.
    pub container: String,
    /// Audio codec of the saved replay.
    pub audio_codec: String,
    /// Directory the saved replays are written to.
    pub output_dir: PathBuf,
    /// The concrete MKV file a full session is written to. Replay mode ignores it.
    pub session_output_path: PathBuf,
    /// Private unix socket used for the GSR IPC.
    pub socket_path: PathBuf,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            capture_target: "DP-2".to_string(),
            mode: CaptureMode::Replay,
            restore_portal_session: false,
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            fps: DEFAULT_FPS,
            codec: VideoCodec::H264,
            encoder: VideoEncoder::Gpu,
            replay_seconds: DEFAULT_REPLAY_SECONDS,
            replay_storage: ReplayStorage::Ram,
            video_bitrate_kbps: DEFAULT_VIDEO_BITRATE_KBPS,
            audio_bitrate_kbps: DEFAULT_AUDIO_BITRATE_KBPS,
            audio_sources: Vec::new(),
            container: "mp4".to_string(),
            audio_codec: "aac".to_string(),
            output_dir: Paths::default_output_dir(),
            session_output_path: PathBuf::new(),
            socket_path: Paths::default_socket_path(),
        }
    }
}

impl CaptureConfig {
    /// The argument vector handed to `gpu-screen-recorder`.
    ///
    /// Replay mode keeps the original `-r`/`-replay-storage <dir>` arguments. Full session mode
    /// omits both and writes one file to `session_output_path`. Session files use MKV because it
    /// is crash-resilient: every written cluster stays playable even if the process is killed,
    /// while an unfinalized MP4 can lose its index and become unreadable.
    pub fn gsr_args(&self) -> Vec<String> {
        let session = self.mode.is_session();
        let container = if session { "mkv" } else { self.container.as_str() };
        let mut args = vec![
            "-w".to_string(),
            self.capture_target.clone(),
            "-f".to_string(),
            self.fps.to_string(),
            "-s".to_string(),
            format!("{}x{}", self.width, self.height),
            "-c".to_string(),
            container.to_string(),
            "-ac".to_string(),
            self.audio_codec.clone(),
            "-ab".to_string(),
            self.audio_bitrate_kbps.to_string(),
            // Constant bitrate keeps the RAM replay buffer from growing with scene complexity.
            "-bm".to_string(),
            "cbr".to_string(),
            "-q".to_string(),
            self.video_bitrate_kbps.to_string(),
        ];
        if !session {
            args.push("-r".to_string());
            args.push(self.replay_seconds.to_string());
            args.push("-replay-storage".to_string());
            args.push(self.replay_storage.gsr_token().to_string());
        }
        args.push("-k".to_string());
        args.push(self.codec.gsr_token().to_string());
        args.push("-encoder".to_string());
        args.push(self.encoder.gsr_token().to_string());
        args.extend(["-fallback-cpu-encoding".to_string(), "no".to_string()]);
        args.push("-o".to_string());
        args.push(if session {
            let path = if self.session_output_path.as_os_str().is_empty() {
                self.output_dir.join("session.mkv")
            } else {
                self.session_output_path.clone()
            };
            path.display().to_string()
        } else {
            self.output_dir.display().to_string()
        });
        args.push("-ipc".to_string());
        args.push(self.socket_path.display().to_string());

        if self.capture_target == "portal" {
            if let Ok(root) = crate::storage::config_dir() {
                args.push("-portal-session-token-filepath".into());
                args.push(root.join("capture-restore-token").to_string_lossy().into());
            }
            args.push("-restore-portal-session".to_string());
            args.push(if self.restore_portal_session { "yes" } else { "no" }.to_string());
        }

        for source in &self.audio_sources {
            args.push("-a".to_string());
            args.push(source.clone());
        }

        args
    }

    /// Arithmetic estimate of the replay buffer size, in megabytes.
    ///
    /// This is an estimate derived from the configured bitrates, not a measurement of the
    /// engine's real allocation or file size.
    pub fn estimated_buffer_megabytes(&self) -> f64 {
        let video_kbps = self.video_bitrate_kbps as f64;
        let audio_kbps = self.audio_bitrate_kbps as f64 * self.audio_sources.len() as f64;
        let total_kbps = video_kbps + audio_kbps;
        (total_kbps * self.replay_seconds as f64) / 8.0 / 1000.0
    }

    /// A human readable `1280x720@30` label.
    pub fn quality_label(&self) -> String {
        format!("{}x{}@{}", self.width, self.height, self.fps)
    }
}

/// The OS specific directories the application uses.
pub struct Paths;

impl Paths {
    /// Private runtime directory, used for the IPC socket and the live capture state.
    pub fn runtime_dir() -> Result<PathBuf> {
        if let Some(path) = std::env::var_os("LAQTAH_RUNTIME_DIR") {
            return Ok(PathBuf::from(path));
        }
        #[cfg(windows)]
        {
            let base = std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("TEMP").map(PathBuf::from))
                .context("LOCALAPPDATA and TEMP are not set")?;
            Ok(base.join("Laqtah").join("runtime"))
        }
        #[cfg(not(windows))]
        {
            let base = std::env::var_os("XDG_RUNTIME_DIR")
                .map(PathBuf::from)
                .context("XDG_RUNTIME_DIR is not set")?;
            Ok(base.join("laqtah"))
        }
    }

    /// Persistent state directory, used for logs and the capture state file.
    pub fn state_dir() -> Result<PathBuf> {
        #[cfg(windows)]
        {
            let base = std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("TEMP").map(PathBuf::from))
                .context("LOCALAPPDATA and TEMP are not set")?;
            Ok(base.join("Laqtah").join("state"))
        }
        #[cfg(not(windows))]
        {
            let base = std::env::var_os("XDG_STATE_HOME")
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state"))
                })
                .context("neither XDG_STATE_HOME nor HOME is set")?;
            Ok(base.join("laqtah"))
        }
    }

    /// Default private IPC path. Windows uses a named pipe; Linux uses the GSR socket.
    pub fn default_socket_path() -> PathBuf {
        #[cfg(windows)]
        {
            PathBuf::from(r"\\.\pipe\laqtah-gsr")
        }
        #[cfg(not(windows))]
        {
            if let Ok(root) = Self::runtime_dir() {
                return root.join("gsr.sock");
            }
            std::env::var_os("XDG_RUNTIME_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir)
                .join("laqtah")
                .join("gsr.sock")
        }
    }

    /// Default directory for saved replays.
    pub fn default_output_dir() -> PathBuf {
        #[cfg(windows)]
        {
            std::env::var_os("USERPROFILE")
                .map(|home| PathBuf::from(home).join("Videos"))
                .or_else(|| std::env::var_os("TEMP").map(PathBuf::from))
                .unwrap_or_else(std::env::temp_dir)
        }
        #[cfg(not(windows))]
        {
            std::env::var_os("XDG_VIDEOS_DIR")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Videos")))
                .unwrap_or_else(std::env::temp_dir)
        }
    }

    /// Creates a private directory.
    ///
    /// Linux applies owner-only Unix permissions. Windows creates the directory through the
    /// normal user ACL and has no equivalent mode-bit check yet; the installer/launcher owns the
    /// eventual DACL hardening.
    pub fn create_private_dir(path: &Path) -> Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
            if !path.exists() {
                std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path)?;
            }
            let metadata = std::fs::symlink_metadata(path)?;
            // SAFETY: geteuid takes no arguments and returns the effective user ID.
            if !metadata.is_dir()
                || metadata.uid() != unsafe { libc::geteuid() }
                || metadata.permissions().mode() & 0o077 != 0
            {
                anyhow::bail!(
                    "{} must be a private directory owned by this user; permissions were not changed",
                    path.display()
                );
            }
            Ok(())
        }
        #[cfg(windows)]
        {
            std::fs::create_dir_all(path)?;
            if !std::fs::metadata(path)?.is_dir() {
                anyhow::bail!("{} is not a directory", path.display());
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        let index = args.iter().position(|arg| arg == flag)?;
        args.get(index + 1).map(String::as_str)
    }

    #[test]
    fn automatic_encoding_omits_the_encoder_flag_and_maps_every_quality_option() {
        let config = CaptureConfig {
            width: 2560,
            height: 1440,
            fps: 120,
            video_bitrate_kbps: 50_000,
            ..Default::default()
        };
        let args = config.gsr_args();
        assert_eq!(value(&args, "-k"), Some("h264"));
        assert_eq!(value(&args, "-encoder"), Some("gpu"));
        assert_eq!(value(&args, "-q"), Some("50000"));
        assert_eq!(value(&args, "-s"), Some("2560x1440"));
        assert_eq!(value(&args, "-f"), Some("120"));
        assert_eq!(value(&args, "-fallback-cpu-encoding"), Some("no"));
    }

    #[test]
    fn gpu_and_cpu_encoders_use_their_engine_tokens() {
        let config = CaptureConfig { encoder: VideoEncoder::Gpu, ..Default::default() };
        assert_eq!(value(&config.gsr_args(), "-encoder"), Some("gpu"));

        let config = CaptureConfig { encoder: VideoEncoder::Cpu, ..Default::default() };
        assert_eq!(value(&config.gsr_args(), "-encoder"), Some("cpu"));
    }

    #[test]
    fn every_codec_is_passed_as_its_engine_token() {
        for codec in VideoCodec::ALL {
            let config = CaptureConfig { codec, ..Default::default() };
            assert_eq!(value(&config.gsr_args(), "-k"), Some(codec.gsr_token()));
        }
    }

    #[test]
    fn ram_and_disk_storage_are_passed_explicitly() {
        let ram = CaptureConfig { replay_storage: ReplayStorage::Ram, ..Default::default() };
        assert_eq!(value(&ram.gsr_args(), "-replay-storage"), Some("ram"));

        let disk = CaptureConfig { replay_storage: ReplayStorage::Disk, ..Default::default() };
        assert_eq!(value(&disk.gsr_args(), "-replay-storage"), Some("disk"));

        // Auto never reaches the engine; the defensive mapping is RAM.
        let auto = CaptureConfig { replay_storage: ReplayStorage::Auto, ..Default::default() };
        assert_eq!(value(&auto.gsr_args(), "-replay-storage"), Some("ram"));
    }

    #[test]
    fn replay_arguments_keep_the_buffer_length_and_directory_output() {
        let config = CaptureConfig {
            replay_seconds: 120,
            replay_storage: ReplayStorage::Disk,
            output_dir: PathBuf::from("/tmp/laqtah-inbox"),
            ..Default::default()
        };
        let args = config.gsr_args();
        assert_eq!(value(&args, "-r"), Some("120"));
        assert_eq!(value(&args, "-replay-storage"), Some("disk"));
        assert_eq!(value(&args, "-o"), Some("/tmp/laqtah-inbox"));
        assert_eq!(value(&args, "-c"), Some("mp4"));
    }

    #[test]
    fn session_arguments_write_one_mkv_file_without_replay_flags() {
        let config = CaptureConfig {
            mode: CaptureMode::Session,
            replay_seconds: 300,
            replay_storage: ReplayStorage::Disk,
            session_output_path: PathBuf::from("/tmp/laqtah-inbox/session-abc.mkv"),
            ..Default::default()
        };
        let args = config.gsr_args();
        assert!(!args.iter().any(|arg| arg == "-r"), "{args:?}");
        assert!(!args.iter().any(|arg| arg == "-replay-storage"), "{args:?}");
        assert_eq!(value(&args, "-o"), Some("/tmp/laqtah-inbox/session-abc.mkv"));
        assert_eq!(value(&args, "-c"), Some("mkv"));
        assert_eq!(value(&args, "-k"), Some("h264"));
        assert_eq!(value(&args, "-f"), Some("30"));
        assert_eq!(value(&args, "-s"), Some("1920x1080"));
    }
}
