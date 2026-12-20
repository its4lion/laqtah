//! Media inspection helpers built on the bundled/system `ffprobe` and `ffmpeg` binaries.
//!
//! These are the same tools the application will use, so the checks below exercise the real
//! decoding path instead of a second, divergent implementation.

use anyhow::{Context, Result, bail};
pub use laqtah_contract::{MediaInfo, StreamInfo};
use serde_json::Value;
use std::path::Path;
use std::process::Command;
use std::{sync::atomic::AtomicBool, time::Duration};

/// Runs `ffprobe` and parses its json output.
pub fn probe(ffprobe_bin: &str, path: &Path) -> Result<MediaInfo> {
    probe_cancellable(ffprobe_bin, path, &AtomicBool::new(false))
}

pub(crate) fn probe_cancellable(
    ffprobe_bin: &str,
    path: &Path,
    cancel: &AtomicBool,
) -> Result<MediaInfo> {
    let output = crate::process::output(
        Command::new(ffprobe_bin)
            .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"])
            .arg(path),
        cancel,
        Duration::from_secs(30),
    )
    .with_context(|| format!("failed to run {ffprobe_bin} on {}", path.display()))?;

    if !output.status.success() {
        bail!(
            "ffprobe failed for {}: {}",
            path.display(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }

    let json: Value = serde_json::from_slice(&output.stdout)
        .with_context(|| format!("ffprobe returned invalid json for {}", path.display()))?;

    let format = json.get("format").cloned().unwrap_or(Value::Null);
    let duration_seconds = format
        .get("duration")
        .and_then(Value::as_str)
        .and_then(|value| value.parse::<f64>().ok())
        .unwrap_or(0.0);
    let size_bytes = format
        .get("size")
        .and_then(Value::as_str)
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    let format_name =
        format.get("format_name").and_then(Value::as_str).unwrap_or("unknown").to_string();

    let mut streams = Vec::new();
    for stream in json.get("streams").and_then(Value::as_array).into_iter().flatten() {
        let tags = stream.get("tags");
        streams.push(StreamInfo {
            start_seconds: stream
                .get("start_time")
                .and_then(Value::as_str)
                .and_then(|s| s.parse().ok())
                .unwrap_or(0.0),
            index: stream.get("index").and_then(Value::as_u64).unwrap_or(0) as u32,
            codec_type: stream
                .get("codec_type")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string(),
            codec_name: stream
                .get("codec_name")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_string(),
            width: stream.get("width").and_then(Value::as_u64).map(|v| v as u32),
            height: stream.get("height").and_then(Value::as_u64).map(|v| v as u32),
            avg_frame_rate: stream
                .get("avg_frame_rate")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            channels: stream.get("channels").and_then(Value::as_u64).map(|v| v as u32),
            sample_rate: stream
                .get("sample_rate")
                .and_then(Value::as_str)
                .and_then(|value| value.parse::<u32>().ok()),
            title: tags
                .and_then(|tags| {
                    tags.get("title").or_else(|| tags.get("name")).and_then(Value::as_str)
                })
                .map(ToString::to_string),
        });
    }

    Ok(MediaInfo { format_name, duration_seconds, size_bytes, streams })
}

/// Fully decodes the file to make sure it is playable end to end.
pub fn decode_check(ffmpeg_bin: &str, path: &Path) -> Result<DecodeReport> {
    let output = Command::new(ffmpeg_bin)
        .args(["-v", "error", "-nostats", "-i"])
        .arg(path)
        .args(["-f", "null", "-"])
        .output()
        .with_context(|| format!("failed to run {ffmpeg_bin} on {}", path.display()))?;

    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Ok(DecodeReport { success: output.status.success(), stderr })
}

/// Result of a full decode pass.
#[derive(Debug, Clone)]
pub struct DecodeReport {
    pub success: bool,
    pub stderr: String,
}

/// Measures the peak level of a stream inside a narrow frequency band.
///
/// Used to prove that a marker played right before the save request is present in the saved
/// clip, and that two different sources carry different content. `stream_index` selects one
/// track of a multi track file; `None` uses the first stream.
pub fn band_peak_db(
    ffmpeg_bin: &str,
    path: &Path,
    frequency_hz: f64,
    stream_index: Option<u32>,
) -> Result<f64> {
    let filter = format!("highpass=f={frequency_hz},lowpass=f={frequency_hz},volumedetect");
    let mut command = Command::new(ffmpeg_bin);
    command.args(["-hide_banner", "-nostats", "-i"]).arg(path);
    match stream_index {
        Some(index) => {
            command.args(["-map", &format!("0:{index}")]);
        }
        None => {
            command.args(["-map", "0:a:0"]);
        }
    }
    let output = command
        .args(["-af", &filter, "-f", "null", "-"])
        .output()
        .with_context(|| format!("failed to run {ffmpeg_bin} on {}", path.display()))?;

    let stderr = String::from_utf8_lossy(&output.stderr);
    // ffmpeg prefixes the filter output, and a file with several streams can produce more than
    // one volumedetect instance, so the last reported value is the one of the mapped stream.
    let mut peak = None;
    for line in stderr.lines() {
        if let Some((_, value)) = line.rsplit_once("max_volume:") {
            let value = value.trim().trim_end_matches("dB").trim();
            if let Ok(decibels) = value.parse::<f64>() {
                peak = Some(decibels);
            }
        }
    }

    if let Some(peak) = peak {
        return Ok(peak);
    }

    bail!(
        "ffmpeg did not report a max_volume for the {frequency_hz} Hz band of {}: {}",
        path.display(),
        stderr.trim()
    )
}
