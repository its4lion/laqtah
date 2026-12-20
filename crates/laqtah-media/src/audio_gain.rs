//! Save-time gain for backends that have no capture-side per-source level.
//!
//! GSR has no per-source gain. Output devices and microphones are adjusted through their
//! PipeWire/PulseAudio nodes, which does not change what the user hears. An application stream
//! has no separate capture volume, so changing its live level would also change that app's
//! playback. Instead the controller rewrites the saved file once: the app's track is scaled,
//! the video and every other track are stream-copied, and the file is replaced atomically.

use crate::media::MediaInfo;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Applies one linear gain to each selected audio stream and replaces the file atomically.
///
/// Video and unselected audio are stream-copied; selected tracks are re-encoded as AAC at the
/// session bitrate. Stream order, track count and duration are preserved so the caller's track
/// metadata still applies. A gain of exactly 1 is ignored.
pub fn apply_audio_gains(
    path: &Path,
    info: &MediaInfo,
    gains: &[(u32, f32)],
    audio_bitrate_kbps: u32,
) -> Result<()> {
    let gains: Vec<(u32, f32)> =
        gains.iter().copied().filter(|(_, factor)| (*factor - 1.0).abs() > f32::EPSILON).collect();
    if gains.is_empty() {
        return Ok(());
    }
    let temp = temporary_path(path, "gain")?;
    let args = gain_arguments(path, &temp, info, &gains, audio_bitrate_kbps);
    let output = crate::process::output(
        Command::new(crate::tools::ffmpeg()).args(&args),
        &AtomicBool::new(false),
        Duration::from_secs(600),
    )
    .inspect_err(|_| {
        let _ = std::fs::remove_file(&temp);
    })?;
    if !output.status.success() {
        let _ = std::fs::remove_file(&temp);
        bail!(
            "Could not apply the application recording levels: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    if let Err(error) = std::fs::rename(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        return Err(error).with_context(|| {
            format!("Could not replace {} with the levelled recording", path.display())
        });
    }
    Ok(())
}

/// Downmixes selected microphone tracks to one channel and replaces the file atomically.
///
/// `audio_positions` indexes [`MediaInfo::audio_streams`], so the caller never has to guess a
/// container stream index or account for the compatibility mix. Only stereo or wider tracks are
/// processed; a track that is already mono is left stream-copied. Stereo uses an explicit
/// half-and-half `pan`; wider or unlabelled layouts are first mixed to stereo so the same `pan`
/// stays safe. Every other audio track and the video are copied, the selected tracks are
/// re-encoded as AAC at the session bitrate, and stream order is preserved.
pub fn apply_audio_mono(
    path: &Path,
    info: &MediaInfo,
    audio_positions: &[usize],
    audio_bitrate_kbps: u32,
) -> Result<()> {
    let tracks: Vec<(u32, u32)> = mono_tracks(info, audio_positions);
    if tracks.is_empty() {
        return Ok(());
    }
    let temp = temporary_path(path, "mono")?;
    let args = mono_arguments(path, &temp, info, &tracks, audio_bitrate_kbps);
    let output = crate::process::output(
        Command::new(crate::tools::ffmpeg()).args(&args),
        &AtomicBool::new(false),
        Duration::from_secs(600),
    )
    .inspect_err(|_| {
        let _ = std::fs::remove_file(&temp);
    })?;
    if !output.status.success() {
        let _ = std::fs::remove_file(&temp);
        bail!(
            "Could not downmix the microphone tracks to mono: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    if let Err(error) = std::fs::rename(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        return Err(error).with_context(|| {
            format!("Could not replace {} with the mono microphone recording", path.display())
        });
    }
    Ok(())
}

/// The container stream index and channel count of each selected microphone track that needs
/// downmixing. Mono tracks and out-of-range positions are ignored.
fn mono_tracks(info: &MediaInfo, audio_positions: &[usize]) -> Vec<(u32, u32)> {
    let audio = info.audio_streams();
    audio_positions
        .iter()
        .filter_map(|position| audio.get(*position))
        .filter_map(|stream| {
            let channels = stream.channels.unwrap_or(2);
            (channels > 1).then_some((stream.index, channels))
        })
        .collect()
}

fn mono_arguments(
    input: &Path,
    output: &Path,
    info: &MediaInfo,
    tracks: &[(u32, u32)],
    audio_bitrate_kbps: u32,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-v".into(),
        "error".into(),
        "-y".into(),
        "-i".into(),
        input.to_string_lossy().into_owned(),
    ];
    let mut filters = Vec::new();
    let mut reencoded = Vec::new();
    let mut audio_outputs = 0u32;
    for stream in &info.streams {
        let is_audio = stream.codec_type == "audio";
        let channels = is_audio
            .then(|| tracks.iter().find(|(index, _)| *index == stream.index))
            .flatten()
            .map(|(_, channels)| *channels);
        match channels {
            Some(channels) => {
                let label = format!("m{}", stream.index);
                // Wider and unlabelled layouts are mixed to stereo first; the explicit pan is
                // then safe and gives the microphone a predictable 50/50 mono fold-down.
                let downmix = if channels == 2 {
                    format!("[0:{}]pan=mono|c0=0.5*c0+0.5*c1[{label}]", stream.index)
                } else {
                    format!(
                        "[0:{}]aformat=channel_layouts=stereo,pan=mono|c0=0.5*c0+0.5*c1[{label}]",
                        stream.index
                    )
                };
                filters.push(downmix);
                args.push("-map".into());
                args.push(format!("[{label}]"));
                reencoded.push(audio_outputs);
            }
            None => {
                args.push("-map".into());
                args.push(format!("0:{}", stream.index));
            }
        }
        if is_audio {
            audio_outputs += 1;
        }
    }
    if !filters.is_empty() {
        args.push("-filter_complex".into());
        args.push(filters.join(";"));
    }
    args.push("-c".into());
    args.push("copy".into());
    for index in reencoded {
        args.push(format!("-c:a:{index}"));
        args.push("aac".into());
        args.push(format!("-b:a:{index}"));
        args.push(format!("{audio_bitrate_kbps}k"));
    }
    args.push("-map_metadata".into());
    args.push("0".into());
    args.push(output.to_string_lossy().into_owned());
    args
}

fn gain_arguments(
    input: &Path,
    output: &Path,
    info: &MediaInfo,
    gains: &[(u32, f32)],
    audio_bitrate_kbps: u32,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-v".into(),
        "error".into(),
        "-y".into(),
        "-i".into(),
        input.to_string_lossy().into_owned(),
    ];
    let mut filters = Vec::new();
    let mut reencoded = Vec::new();
    let mut audio_outputs = 0u32;
    for stream in &info.streams {
        let is_audio = stream.codec_type == "audio";
        let gain =
            is_audio.then(|| gains.iter().find(|(index, _)| *index == stream.index)).flatten();
        match gain {
            Some((_, factor)) => {
                let label = format!("g{}", stream.index);
                filters.push(format!("[0:{}]volume={factor:.6}[{label}]", stream.index));
                args.push("-map".into());
                args.push(format!("[{label}]"));
                reencoded.push(audio_outputs);
            }
            None => {
                args.push("-map".into());
                args.push(format!("0:{}", stream.index));
            }
        }
        if is_audio {
            audio_outputs += 1;
        }
    }
    if !filters.is_empty() {
        args.push("-filter_complex".into());
        args.push(filters.join(";"));
    }
    args.push("-c".into());
    args.push("copy".into());
    for index in reencoded {
        args.push(format!("-c:a:{index}"));
        args.push("aac".into());
        args.push(format!("-b:a:{index}"));
        args.push(format!("{audio_bitrate_kbps}k"));
    }
    args.push("-map_metadata".into());
    args.push("0".into());
    args.push(output.to_string_lossy().into_owned());
    args
}

fn temporary_path(path: &Path, tag: &str) -> Result<PathBuf> {
    let stem = path
        .file_stem()
        .and_then(|name| name.to_str())
        .context("The saved recording has no file name")?;
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .context("The saved recording has no container extension")?;
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    Ok(path.with_file_name(format!("{stem}.{tag}-{nonce}.{extension}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::StreamInfo;

    fn info() -> MediaInfo {
        MediaInfo {
            format_name: "mov,mp4".into(),
            duration_seconds: 10.0,
            size_bytes: 1_000,
            streams: vec![
                stream(0, "video", "h264"),
                stream(1, "audio", "aac"),
                stream(2, "audio", "aac"),
            ],
        }
    }

    fn stream(index: u32, kind: &str, codec: &str) -> StreamInfo {
        StreamInfo {
            index,
            codec_type: kind.into(),
            codec_name: codec.into(),
            width: None,
            height: None,
            avg_frame_rate: None,
            channels: None,
            sample_rate: None,
            title: None,
            start_seconds: 0.0,
        }
    }

    #[test]
    fn only_the_selected_track_is_filtered_and_encoded() {
        let args = gain_arguments(
            Path::new("/clips/in.mp4"),
            Path::new("/clips/out.mp4"),
            &info(),
            &[(2, 0.5)],
            160,
        );
        let joined = args.join(" ");
        assert!(joined.contains("[0:2]volume=0.500000[g2]"), "{joined}");
        assert!(joined.contains("-map 0:0 -map 0:1 -map [g2]"), "{joined}");
        assert!(joined.contains("-c copy"), "{joined}");
        assert!(joined.contains("-c:a:1 aac"), "{joined}");
        assert!(joined.contains("-b:a:1 160k"), "{joined}");
        assert!(!joined.contains("-c:a:0"), "the untouched track stays copied: {joined}");
        assert!(args.last().is_some_and(|last| last == "/clips/out.mp4"));
    }

    #[test]
    fn only_the_microphone_track_is_downmixed_and_encoded() {
        let mut info = info();
        info.streams[1].channels = Some(2);
        info.streams[2].channels = Some(2);
        let args = mono_arguments(
            Path::new("/clips/in.mp4"),
            Path::new("/clips/out.mp4"),
            &info,
            &[(2, 2)],
            160,
        );
        let joined = args.join(" ");
        assert!(joined.contains("[0:2]pan=mono|c0=0.5*c0+0.5*c1[m2]"), "{joined}");
        assert!(joined.contains("-map 0:0 -map 0:1 -map [m2]"), "{joined}");
        assert!(joined.contains("-c copy"), "{joined}");
        assert!(joined.contains("-c:a:1 aac"), "{joined}");
        assert!(joined.contains("-b:a:1 160k"), "{joined}");
        assert!(!joined.contains("-c:a:0"), "the untouched track stays copied: {joined}");
        assert!(args.last().is_some_and(|last| last == "/clips/out.mp4"));
    }

    #[test]
    fn wider_and_unlabelled_layouts_fall_back_through_stereo() {
        let mut info = info();
        info.streams[1].channels = Some(6);
        info.streams[2].channels = None;
        let args = mono_arguments(
            Path::new("/clips/in.mp4"),
            Path::new("/clips/out.mp4"),
            &info,
            &[(1, 6), (2, 2)],
            160,
        );
        let joined = args.join(" ");
        assert!(joined.contains("[0:1]aformat=channel_layouts=stereo,pan=mono"), "{joined}");
        assert!(joined.contains("[0:2]pan=mono"), "{joined}");
        assert!(joined.contains("-c:a:0 aac -b:a:0 160k"), "{joined}");
        assert!(joined.contains("-c:a:1 aac -b:a:1 160k"), "{joined}");
    }

    #[test]
    fn a_track_that_is_already_mono_needs_no_downmix() {
        let mut info = info();
        info.streams[1].channels = Some(1);
        info.streams[2].channels = Some(2);
        assert_eq!(mono_tracks(&info, &[0, 1, 99]), [(2, 2)]);
        assert!(apply_audio_mono(Path::new("/missing.mp4"), &info, &[0], 160).is_ok());
        assert!(apply_audio_mono(Path::new("/missing.mp4"), &info, &[], 160).is_ok());
    }

    #[test]
    fn unity_and_empty_gains_need_no_work() {
        assert!(apply_audio_gains(Path::new("/missing.mp4"), &info(), &[(1, 1.0)], 160).is_ok());
        assert!(apply_audio_gains(Path::new("/missing.mp4"), &info(), &[], 160).is_ok());
    }

    /// Deliberate media validation; runs the system ffmpeg and is not part of the routine gate.
    #[test]
    #[ignore = "runs ffmpeg on a generated file"]
    fn only_the_selected_track_drops_by_the_requested_amount() {
        let dir = std::env::temp_dir().join(format!("laqtah-gain-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("tracks.mp4");
        let status = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=160x120:rate=30:duration=1",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=1",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=880:sample_rate=48000:duration=1",
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-map",
                "2:a",
                "-c:v",
                "mpeg4",
                "-q:v",
                "5",
                "-c:a",
                "aac",
                "-b:a",
                "160k",
                "-shortest",
            ])
            .arg(&source)
            .status()
            .unwrap();
        assert!(status.success(), "could not generate the fixture");
        let before = crate::media::probe("ffprobe", &source).unwrap();
        assert_eq!(before.audio_streams().len(), 2);
        let first = mean_volume_db(&source, 0);
        let second = mean_volume_db(&source, 1);
        apply_audio_gains(&source, &before, &[(1, 0.5)], 160).unwrap();
        let after = crate::media::probe("ffprobe", &source).unwrap();
        assert_eq!(after.streams.len(), before.streams.len());
        assert_eq!(after.audio_streams().len(), 2);
        assert_eq!(
            after.video_streams()[0].codec_name,
            before.video_streams()[0].codec_name,
            "video must be copied"
        );
        let first_after = mean_volume_db(&source, 0);
        let second_after = mean_volume_db(&source, 1);
        assert!(
            (first_after - (first - 6.0206)).abs() < 0.6,
            "selected track: {first} -> {first_after} dB"
        );
        assert!(
            (second_after - second).abs() < 0.6,
            "untouched track: {second} -> {second_after} dB"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Deliberate media validation; runs the system ffmpeg and is not part of the routine gate.
    #[test]
    #[ignore = "runs ffmpeg on a generated file"]
    fn only_the_microphone_track_becomes_mono_and_others_and_video_are_preserved() {
        let dir = std::env::temp_dir().join(format!("laqtah-mono-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("tracks.mkv");
        let status = Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=160x120:rate=30:duration=1",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=1",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=880:sample_rate=48000:duration=1",
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-map",
                "2:a",
                "-c:v",
                "mpeg4",
                "-q:v",
                "5",
                "-c:a:0",
                "aac",
                "-b:a:0",
                "160k",
                "-c:a:1",
                "pcm_s16le",
                "-ac",
                "2",
                "-shortest",
            ])
            .arg(&source)
            .status()
            .unwrap();
        assert!(status.success(), "could not generate the fixture");
        let before = crate::media::probe("ffprobe", &source).unwrap();
        assert_eq!(before.audio_streams().len(), 2);
        assert!(before.audio_streams().iter().all(|stream| stream.channels == Some(2)));
        assert_eq!(before.audio_streams()[0].codec_name, "aac");
        assert_eq!(before.audio_streams()[1].codec_name, "pcm_s16le");

        // Position 0 is the microphone track; the other track and the video must be copied.
        apply_audio_mono(&source, &before, &[0], 160).unwrap();
        let after = crate::media::probe("ffprobe", &source).unwrap();
        assert_eq!(after.streams.len(), before.streams.len());
        assert_eq!(after.video_streams().len(), 1);
        assert_eq!(after.audio_streams().len(), 2);
        assert_eq!(after.video_streams()[0].codec_name, before.video_streams()[0].codec_name);
        assert_eq!(after.audio_streams()[0].channels, Some(1), "the microphone is mono");
        assert_eq!(after.audio_streams()[0].codec_name, "aac");
        assert_eq!(after.audio_streams()[1].channels, Some(2), "the other track stays stereo");
        assert_eq!(
            after.audio_streams()[1].codec_name,
            "pcm_s16le",
            "the other track is stream-copied"
        );
        assert!(after.audio_streams()[0].index < after.audio_streams()[1].index);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn mean_volume_db(path: &Path, audio_index: usize) -> f64 {
        let output = Command::new("ffmpeg")
            .args(["-hide_banner", "-i"])
            .arg(path)
            .args(["-map", &format!("0:a:{audio_index}"), "-af", "volumedetect", "-f", "null", "-"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        let line = stderr
            .lines()
            .find(|line| line.contains("mean_volume:"))
            .expect("ffmpeg did not report a mean volume");
        line.split("mean_volume:").nth(1).unwrap().trim().trim_end_matches(" dB").parse().unwrap()
    }
}
