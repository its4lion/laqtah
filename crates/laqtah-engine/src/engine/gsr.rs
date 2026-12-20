//! The Linux port: GSR as a supervised subprocess with private IPC.
//!
//! The engine thread validates the file the subprocess wrote; this module only owns the
//! subprocess, and verifies the audio sources before a capture is accepted.

use super::{DetachedSave, Recorder, SaveOutcome};
use anyhow::{Context, Result, bail};
use laqtah_capabilities as capabilities;
use laqtah_contract::{
    CaptureMode, CaptureSettings, SESSION_SAVE_MESSAGE, VideoCodec, VideoEncoder,
};
use laqtah_session::{GSR_BIN, GsrProcess};
use laqtah_storage::config::CaptureConfig;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The GSR subprocess of one capture.
#[derive(Default)]
pub struct GsrRecorder {
    process: Option<GsrProcess>,
    sources: Vec<(String, String)>,
    mix_first: bool,
    mode: CaptureMode,
    /// The concrete file a full session writes, kept after the process is gone.
    session_path: Option<PathBuf>,
}

impl Recorder for GsrRecorder {
    fn start(&mut self, settings: &CaptureSettings, inbox: &Path) -> Result<()> {
        validate_codec_and_encoder(settings.codec, settings.encoder)?;
        let devices = capabilities::audio_sources()?;
        let sources = settings
            .audio_source_ids
            .iter()
            .map(|id| {
                devices
                    .iter()
                    .find(|source| source.id == *id)
                    .map(|source| (source.id.clone(), source.label.clone()))
                    .with_context(|| format!("The selected audio source {id} disappeared"))
            })
            .collect::<Result<Vec<_>>>()?;
        std::fs::create_dir_all(inbox)?;
        let mut audio_sources = settings.audio_source_ids.clone();
        if settings.has_compatibility_mix() {
            audio_sources.insert(0, audio_sources.join("|"));
        }
        // A full session writes one MKV file instead of a directory of replay saves. MKV is
        // chosen for crash resilience: a killed writer leaves playable clusters, while an
        // unfinalized MP4 can lose the index needed to read the file.
        let session_path = settings
            .is_session()
            .then(|| inbox.join(format!("session-{}.mkv", laqtah_storage::storage::new_clip_id())));
        let config = CaptureConfig {
            capture_target: settings.target_id.clone(),
            mode: settings.mode,
            restore_portal_session: settings.restore_portal_session,
            width: settings.quality.width,
            height: settings.quality.height,
            fps: settings.quality.fps,
            codec: settings.codec,
            encoder: settings.encoder,
            replay_seconds: settings.replay_seconds,
            replay_storage: settings.replay_storage,
            video_bitrate_kbps: settings.video_bitrate_kbps,
            audio_bitrate_kbps: settings.audio_bitrate_kbps,
            audio_sources,
            container: session_path.as_ref().map_or_else(|| "mp4".into(), |_| "mkv".into()),
            output_dir: inbox.to_path_buf(),
            session_output_path: session_path.clone().unwrap_or_default(),
            ..CaptureConfig::default()
        };
        let process = GsrProcess::start(config)?;
        self.process = Some(process);
        self.sources = sources;
        self.mix_first = settings.has_compatibility_mix();
        self.mode = settings.mode;
        self.session_path = session_path;
        Ok(())
    }

    fn sources(&self) -> &[(String, String)] {
        &self.sources
    }

    fn mode(&self) -> CaptureMode {
        self.mode
    }

    fn recording_path(&self) -> Option<PathBuf> {
        self.session_path.clone()
    }

    fn has_compatibility_mix(&self) -> bool {
        self.mix_first
    }

    fn save(&mut self, seconds: Option<u64>) -> Result<SaveOutcome> {
        if self.mode.is_session() {
            bail!("{SESSION_SAVE_MESSAGE}");
        }
        let process = self.process.as_ref().context("Start recording before saving a replay")?;
        let saved = process.save(seconds)?;
        Ok(SaveOutcome { path: saved.path, reply_latency: saved.reply_latency })
    }

    fn detach_save(&mut self) -> Result<Option<Box<dyn DetachedSave>>> {
        if self.mode.is_session() {
            bail!("{SESSION_SAVE_MESSAGE}");
        }
        let process = self.process.as_ref().context("Start recording before saving a replay")?;
        Ok(Some(Box::new(GsrDetachedSave { socket_path: process.socket_path().to_path_buf() })))
    }

    fn stop(&mut self) -> Result<Option<SaveOutcome>> {
        let Some(mut process) = self.process.take() else {
            return Ok(None);
        };
        let path = self.session_path.clone();
        let started = std::time::Instant::now();
        process.stop()?;
        if !self.mode.is_session() {
            return Ok(None);
        }
        let path = path.context("the full session has no output file")?;
        Ok(Some(SaveOutcome { path, reply_latency: started.elapsed() }))
    }

    fn is_running(&mut self) -> bool {
        self.process.as_mut().is_some_and(GsrProcess::is_running)
    }

    /// A source that disappeared, or an audio server that stopped answering.
    fn lost_source(&mut self) -> Option<String> {
        match capabilities::audio_sources() {
            Ok(devices) => self
                .sources
                .iter()
                // Apps can become silent/close and return; the selector stays scoped to
                // that app. Never substitute desktop audio or stop a healthy replay for it.
                .find(|(id, _)| !id.starts_with("app:") && !devices.iter().any(|d| d.id == *id))
                .map(|(_, label)| label.clone()),
            Err(_) => Some("Audio server unavailable".into()),
        }
    }
}

/// A save that GSR performs over its private socket while the engine loop stays free.
struct GsrDetachedSave {
    socket_path: PathBuf,
}

impl DetachedSave for GsrDetachedSave {
    fn save(self: Box<Self>, seconds: Option<u64>) -> Result<SaveOutcome> {
        let saved = laqtah_session::save_via_socket(&self.socket_path, seconds)?;
        Ok(SaveOutcome { path: saved.path, reply_latency: saved.reply_latency })
    }
}

/// Refuses a selection the engine cannot encode instead of silently falling back.
///
/// GSR's CPU encoder is H.264 only. A GPU codec must also appear in the engine's own
/// `--info` report; an unsupported AV1 or HEVC choice fails here with the reason visible.
fn validate_codec_and_encoder(codec: VideoCodec, encoder: VideoEncoder) -> Result<()> {
    if encoder == VideoEncoder::Cpu {
        if codec != VideoCodec::H264 {
            bail!(
                "CPU encoding supports H.264 only. Choose the GPU encoder for {} or select H.264.",
                codec.label()
            );
        }
        return Ok(());
    }
    validate_gpu_codec(codec, &gpu_video_codecs()?)
}

fn validate_gpu_codec(codec: VideoCodec, supported: &[String]) -> Result<()> {
    if supported.iter().any(|token| token == codec.gsr_token()) {
        return Ok(());
    }
    let hint = match codec {
        VideoCodec::Av1 => " AV1 requires a GPU with AV1 encoding support.",
        VideoCodec::Hevc => " H.265 requires a GPU with HEVC encoding support.",
        VideoCodec::Vp8 | VideoCodec::Vp9 => {
            " The engine advertises no hardware encoder for this codec."
        }
        VideoCodec::H264 => "",
    };
    bail!(
        "{} hardware encoding is not available on this GPU.{hint} Select another codec or let the engine choose; Laqtah does not fall back silently.",
        codec.label()
    )
}

/// The codecs the installed GSR build reports for this GPU.
fn gpu_video_codecs() -> Result<Vec<String>> {
    let output = laqtah_media::process::bounded_output(Command::new(GSR_BIN).arg("--info"))
        .with_context(|| format!("failed to run {GSR_BIN} --info"))?;
    if !output.status.success() {
        bail!(
            "Could not verify GPU video codec support: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    parse_video_codecs(&String::from_utf8_lossy(&output.stdout))
        .context("The capture engine did not report its supported video codecs")
}

/// Reads the `section=video_codecs` block of `gpu-screen-recorder --info`.
fn parse_video_codecs(text: &str) -> Option<Vec<String>> {
    let mut in_codecs = false;
    let mut codecs = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(section) = line.strip_prefix("section=") {
            in_codecs = section == "video_codecs";
            continue;
        }
        if in_codecs && !line.is_empty() {
            codecs.push(line.to_string());
        }
    }
    (!codecs.is_empty()).then_some(codecs)
}

#[cfg(test)]
mod tests {
    use super::*;

    const INFO: &str = "\
section=system_info
display_server|wayland
section=video_codecs
h264
h264_software
hevc
av1
section=image_formats
jpeg
png
section=containers
mp4
mkv
";

    #[test]
    fn info_parser_keeps_only_the_video_codec_section() {
        assert_eq!(
            parse_video_codecs(INFO),
            Some(vec!["h264".into(), "h264_software".into(), "hevc".into(), "av1".into()])
        );
        assert_eq!(parse_video_codecs("section=video_codecs\n"), None);
    }

    #[test]
    fn cpu_encoding_refuses_every_codec_but_h264() {
        assert!(validate_codec_and_encoder(VideoCodec::H264, VideoEncoder::Cpu).is_ok());
        let error =
            validate_codec_and_encoder(VideoCodec::Av1, VideoEncoder::Cpu).unwrap_err().to_string();
        assert!(error.contains("H.264 only"));
    }

    #[test]
    fn gpu_validation_names_the_unsupported_codec_without_falling_back() {
        let supported = parse_video_codecs(INFO).unwrap();
        assert!(validate_gpu_codec(VideoCodec::H264, &supported).is_ok());
        assert!(validate_gpu_codec(VideoCodec::Av1, &supported).is_ok());
        let error = validate_gpu_codec(VideoCodec::Vp9, &supported).unwrap_err().to_string();
        assert!(error.contains("VP9"));
        assert!(error.contains("does not fall back silently"));
        let error = validate_gpu_codec(VideoCodec::Av1, &["h264".to_string()]).unwrap_err();
        assert!(error.to_string().contains("AV1 requires a GPU"));
    }

    #[test]
    fn a_full_session_refuses_replay_saves_before_touching_the_process() {
        let mut recorder = GsrRecorder { mode: CaptureMode::Session, ..Default::default() };
        for error in [
            recorder.save(None).unwrap_err(),
            recorder.detach_save().err().expect("detach_save must refuse"),
        ] {
            assert!(error.to_string().contains(SESSION_SAVE_MESSAGE), "{error}");
        }
    }

    #[test]
    fn a_replay_stop_does_not_claim_a_session_file() {
        let mut recorder = GsrRecorder::default();
        assert!(recorder.stop().unwrap().is_none());
    }
}
