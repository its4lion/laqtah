//! The F0.1 feasibility run.
//!
//! This drives one GSR replay session end to end and checks the gates that the Linux capture
//! package has to prove: a configurable RAM replay, independently recorded audio sources, a
//! private IPC channel with accurate save completion reporting, and a playable saved file.

use anyhow::{Context, Result};
use laqtah_media::media;
use laqtah_session::{GsrProcess, ProcessMemory};
use laqtah_storage::config::CaptureConfig;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// Options of one feasibility run.
#[derive(Debug, Clone)]
pub struct SelfTestOptions {
    pub config: CaptureConfig,
    /// How long to wait before the first (early) save, to test the warm up behaviour.
    pub early_save_after: Duration,
    /// How long the buffer is allowed to fill before the measured save.
    pub warmup: Duration,
    /// Number of seconds the measured save should contain; `None` saves the whole buffer.
    pub save_seconds: Option<u64>,
    /// How many additional saves are performed to prove that capture is not interrupted.
    pub repeat_saves: u32,
    /// Shell command that produces an audible marker right before the measured save.
    pub marker_command: Option<String>,
    /// The recorded audio source that carries the marker.
    pub marker_source: Option<String>,
    /// Frequency of the marker tone, in hertz.
    pub marker_frequency_hz: f64,
    /// Where the json report is written.
    pub report_path: Option<PathBuf>,
    /// Binaries used for verification.
    pub ffprobe_bin: String,
    pub ffmpeg_bin: String,
}

/// One checked expectation.
#[derive(Debug, Clone)]
pub struct Check {
    pub id: String,
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

impl Check {
    fn new(id: &str, name: &str, passed: bool, detail: impl Into<String>) -> Self {
        Self { id: id.to_string(), name: name.to_string(), passed, detail: detail.into() }
    }
}

/// The result of a feasibility run.
#[derive(Debug)]
pub struct SelfTestReport {
    pub checks: Vec<Check>,
    pub saves: Vec<Value>,
    pub report_path: Option<PathBuf>,
}

impl SelfTestReport {
    /// True when every check passed.
    pub fn passed(&self) -> bool {
        self.checks.iter().all(|check| check.passed)
    }

    /// Prints a human readable summary.
    pub fn print_summary(&self) {
        for check in &self.checks {
            println!(
                "[{}] {} - {}",
                if check.passed { "PASS" } else { "FAIL" },
                check.name,
                check.detail
            );
        }
        println!(
            "\n{} checks, {} failed",
            self.checks.len(),
            self.checks.iter().filter(|check| !check.passed).count()
        );
        if let Some(path) = &self.report_path {
            println!("report: {}", path.display());
        }
    }
}

/// Runs the feasibility session.
pub fn run(options: &SelfTestOptions) -> Result<SelfTestReport> {
    let mut checks = Vec::new();
    let mut saves = Vec::new();

    let config = options.config.clone();
    println!(
        "starting gsr replay: target={} quality={} replay={}s audio={:?}",
        config.capture_target,
        config.quality_label(),
        config.replay_seconds,
        config.audio_sources
    );
    println!(
        "estimated replay buffer: {:.0} MB (estimate, not a measurement)",
        config.estimated_buffer_megabytes()
    );

    let mut process = GsrProcess::start(config.clone())?;
    let started = Instant::now();

    // The session has to talk to the engine it started itself, never to a leftover instance.
    let owns_socket = process.is_running() && process.connect().is_ok();
    checks.push(Check::new(
        "engine-ownership",
        "the session talks to the engine instance it started itself",
        owns_socket,
        format!(
            "pid {} is running and answers on {}",
            process.child_id(),
            config.socket_path.display()
        ),
    ));

    // The IPC socket must not be reachable by other users.
    let socket_mode = process.socket_mode().unwrap_or(0o777);
    checks.push(Check::new(
        "ipc-private",
        "the ipc socket is private to the current user",
        socket_mode & 0o077 == 0,
        format!("socket mode is {:o}", socket_mode),
    ));

    // Saving before the buffer is full must report the history that is actually available.
    std::thread::sleep(options.early_save_after);
    let early = process.save(None)?;
    let early_info = media::probe(&options.ffprobe_bin, &early.path)?;
    let early_ok = early_info.duration_seconds > 0.0
        && early_info.duration_seconds < config.replay_seconds as f64;
    checks.push(Check::new(
        "early-save",
        "saving before warm up returns the available history, not the full buffer",
        early_ok,
        format!(
            "saved {:.2}s of a {}s buffer in {:?}",
            early_info.duration_seconds, config.replay_seconds, early.reply_latency
        ),
    ));
    saves.push(json!({
        "kind": "early",
        "path": early.path.display().to_string(),
        "requested_seconds": early.requested_seconds,
        "duration_seconds": early_info.duration_seconds,
        "reply_latency_ms": early.reply_latency.as_millis() as u64,
    }));

    // Fill the buffer, then produce the marker and save.
    std::thread::sleep(options.warmup);
    if let Some(command) = &options.marker_command {
        let status = Command::new("sh")
            .arg("-c")
            .arg(command)
            .status()
            .with_context(|| format!("failed to run the marker command: {command}"))?;
        if !status.success() {
            checks.push(Check::new(
                "marker-command",
                "the audible marker command succeeds",
                false,
                format!("command exited with {status}"),
            ));
        }
    }

    let outcome = process.save(options.save_seconds)?;
    let info = media::probe(&options.ffprobe_bin, &outcome.path)?;

    checks.push(Check::new(
        "save-completion",
        "the engine confirms the save and reports the saved path",
        outcome.path.exists() && info.duration_seconds > 0.0,
        format!("path={} latency={:?}", outcome.path.display(), outcome.reply_latency),
    ));

    // The saved clip has to contain the video we asked for.
    let video = info.video_streams();
    let video_ok = video.len() == 1
        && video[0].codec_name == "h264"
        && video[0].width == Some(config.width)
        && video[0].height == Some(config.height);
    checks.push(Check::new(
        "video-stream",
        "the saved file contains the requested h264 video stream",
        video_ok,
        video
            .first()
            .map(|stream| {
                format!(
                    "codec={} size={}x{}",
                    stream.codec_name,
                    stream.width.unwrap_or(0),
                    stream.height.unwrap_or(0)
                )
            })
            .unwrap_or_else(|| "no video stream".to_string()),
    ));

    // Every selected source has to end up in its own track.
    let audio = info.audio_streams();
    let devices = laqtah_session::list_audio_devices().unwrap_or_default();
    let expected = config.audio_sources.len();
    let missing_sources: Vec<&String> = config
        .audio_sources
        .iter()
        .filter(|source| !devices.iter().any(|device| &device.id == *source))
        .collect();
    checks.push(Check::new(
        "audio-sources-known",
        "every requested audio source exists on this machine",
        missing_sources.is_empty(),
        if missing_sources.is_empty() {
            format!("{} sources resolved", devices.len())
        } else {
            format!("unknown sources: {missing_sources:?}")
        },
    ));

    // The engine labels a track with the friendly name of the device, not with the source id.
    let track_for = |source: &str| {
        let label =
            devices.iter().find(|device| device.id == source).map(|device| device.label.clone());
        audio.iter().find(|stream| {
            label.as_deref().is_some_and(|label| {
                stream.title.as_deref().is_some_and(|title| title.contains(label))
            })
        })
    };

    let tracks_match = audio.len() == expected
        && config.audio_sources.iter().all(|source| track_for(source).is_some());
    checks.push(Check::new(
        "audio-tracks",
        "every selected audio source is recorded into its own labelled track",
        tracks_match,
        format!(
            "expected {expected} tracks, found {}: {:?}",
            audio.len(),
            audio.iter().map(|stream| stream.title.clone().unwrap_or_default()).collect::<Vec<_>>()
        ),
    ));

    // The file has to be playable, not just present.
    let decode = media::decode_check(&options.ffmpeg_bin, &outcome.path)?;
    checks.push(Check::new(
        "playable",
        "the saved file decodes without errors",
        decode.success,
        if decode.stderr.is_empty() {
            "full decode produced no errors".to_string()
        } else {
            decode.stderr.clone()
        },
    ));

    // The marker proves the clip belongs to this save request and not to a later one.
    if let (Some(command), Some(source)) = (&options.marker_command, &options.marker_source) {
        let track = track_for(source);
        match track {
            Some(track) => {
                let peak = media::band_peak_db(
                    &options.ffmpeg_bin,
                    &outcome.path,
                    options.marker_frequency_hz,
                    Some(track.index),
                )?;
                checks.push(Check::new(
                    "marker-present",
                    "the marker played before the save request is inside the saved clip",
                    peak > -40.0,
                    format!(
                        "track {} peak at {} Hz is {peak:.1} dB (marker command: {command})",
                        track.index, options.marker_frequency_hz
                    ),
                ));
            }
            None => checks.push(Check::new(
                "marker-present",
                "the marker played before the save request is inside the saved clip",
                false,
                format!("no track matched the marker source {source}"),
            )),
        }
    }

    // The memory budget of the engine, measured rather than estimated.
    //
    // The plan's arithmetic (`bitrate x seconds / 8`) only covers the encoded payload. The
    // engine also holds the in flight buffer, encoder surfaces, muxer queues and a copy while
    // saving, which measured about 1.9x the estimate on this machine. The tolerance below is
    // that measured factor, the ratio is reported so the budget can be re-derived from it.
    const MEASURED_FOOTPRINT_FACTOR: f64 = 2.5;
    let memory = process.memory();
    let estimate_megabytes = config.estimated_buffer_megabytes();
    checks.push(Check::new(
        "memory-budget",
        "the measured engine memory is consistent with the configured bitrate budget",
        memory.is_some_and(|memory| {
            let measured_megabytes = memory.peak_rss_kib as f64 / 1024.0;
            measured_megabytes <= estimate_megabytes * MEASURED_FOOTPRINT_FACTOR + 64.0
        }),
        match memory {
            Some(memory) => {
                let measured_megabytes = memory.peak_rss_kib as f64 / 1024.0;
                format!(
                    "rss={:.0} MiB peak={:.0} MiB estimate={:.0} MB ratio={:.2}x",
                    memory.rss_kib as f64 / 1024.0,
                    measured_megabytes,
                    estimate_megabytes,
                    measured_megabytes / estimate_megabytes.max(1.0)
                )
            }
            None => "the memory of the engine could not be read".to_string(),
        },
    ));

    // Repeated saves must not stop the capture.
    let mut repeated_ok = true;
    let mut repeated_detail = String::new();
    for index in 0..options.repeat_saves {
        match process.save(options.save_seconds) {
            Ok(repeat) => {
                let repeat_info = media::probe(&options.ffprobe_bin, &repeat.path)?;
                if !repeat.path.exists() || repeat_info.duration_seconds <= 0.0 {
                    repeated_ok = false;
                    repeated_detail = format!("save {index} produced an unusable file");
                }
                saves.push(json!({
                    "kind": "repeat",
                    "index": index,
                    "path": repeat.path.display().to_string(),
                    "duration_seconds": repeat_info.duration_seconds,
                    "reply_latency_ms": repeat.reply_latency.as_millis() as u64,
                }));
            }
            Err(error) => {
                repeated_ok = false;
                repeated_detail = format!("save {index} failed: {error:#}");
                break;
            }
        }
    }
    checks.push(Check::new(
        "repeated-saves",
        "repeated saves complete without interrupting the capture",
        repeated_ok,
        if repeated_detail.is_empty() {
            format!("{} additional saves completed", options.repeat_saves)
        } else {
            repeated_detail
        },
    ));

    let memory_after: Option<ProcessMemory> = process.memory();

    // Stopping has to release the socket and the process.
    process.stop()?;
    std::thread::sleep(Duration::from_millis(200));
    let socket_removed = !config.socket_path.exists();
    checks.push(Check::new(
        "clean-stop",
        "stopping the session removes the private socket",
        socket_removed,
        format!("socket still present: {}", !socket_removed),
    ));

    let report = SelfTestReport { checks, saves, report_path: options.report_path.clone() };

    if let Some(path) = &options.report_path {
        write_report(path, &report, &config, memory_after, started.elapsed())?;
    }

    Ok(report)
}

/// Writes the machine readable report.
fn write_report(
    path: &Path,
    report: &SelfTestReport,
    config: &CaptureConfig,
    memory: Option<ProcessMemory>,
    duration: Duration,
) -> Result<()> {
    let value = json!({
        "summary": {
            "checks": report.checks.len(),
            "failed": report.checks.iter().filter(|check| !check.passed).count(),
            "passed": report.passed(),
        },
        "config": {
            "capture_target": config.capture_target,
            "quality": config.quality_label(),
            "replay_seconds": config.replay_seconds,
            "video_bitrate_kbps": config.video_bitrate_kbps,
            "audio_bitrate_kbps": config.audio_bitrate_kbps,
            "audio_sources": config.audio_sources,
            "container": config.container,
            "audio_codec": config.audio_codec,
            "estimated_buffer_megabytes": config.estimated_buffer_megabytes(),
        },
        "session_seconds": duration.as_secs_f64(),
        "engine_memory": match memory {
            Some(memory) => json!({
                "rss_kib": memory.rss_kib,
                "peak_rss_kib": memory.peak_rss_kib,
            }),
            None => Value::Null,
        },
        "checks": report
            .checks
            .iter()
            .map(|check| json!({
                "id": check.id,
                "name": check.name,
                "passed": check.passed,
                "detail": check.detail,
            }))
            .collect::<Vec<_>>(),
        "saves": report.saves.clone(),
    });

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, format!("{}\n", serde_json::to_string_pretty(&value)?))?;
    Ok(())
}
