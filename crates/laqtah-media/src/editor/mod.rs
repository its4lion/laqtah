//! Cached preparation audio and safe timeline exports. The same alignment rules drive preview.
mod project;
pub use project::{export_project_cancellable, export_timeline_cancellable};

use crate::library;
use crate::{edits, media, pcm::RATE};
use anyhow::{Context, Result, bail};
pub use laqtah_contract::ProbeSummary;
use laqtah_contract::{EditModel, PreparedClip, PreparedTrack};
use laqtah_storage::storage;
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
pub fn probe_summary(path: &Path) -> Result<ProbeSummary> {
    let info = media::probe(&crate::tools::ffprobe(), path)?;
    let video = info.streams.iter().find(|s| s.codec_type == "video").context("No video stream")?;
    let fps = video
        .avg_frame_rate
        .as_deref()
        .and_then(|s| s.split_once('/'))
        .and_then(|(a, b)| Some(a.parse::<f32>().ok()? / b.parse::<f32>().ok()?))
        .unwrap_or(30.0);
    Ok(ProbeSummary {
        duration_seconds: info.duration_seconds,
        width: video.width.unwrap_or(0),
        height: video.height.unwrap_or(0),
        fps,
        audio_labels: info
            .audio_streams()
            .iter()
            .map(|s| library::audio_track_label(s.title.as_deref().unwrap_or("Audio")).to_string())
            .collect(),
    })
}
pub fn editor_cache_dir() -> Result<PathBuf> {
    Ok(std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".cache")))
        .context("HOME is not set")?
        .join("laqtah/editor"))
}

fn independent_streams<'media>(
    path: &Path,
    info: &'media media::MediaInfo,
) -> Vec<&'media media::StreamInfo> {
    let metadata = library::Library::read_metadata(path);
    info.audio_streams()
        .into_iter()
        .filter(|stream| {
            !metadata.as_ref().is_some_and(|metadata| {
                metadata
                    .audio_tracks
                    .iter()
                    .any(|track| track.stream_index == stream.index && track.is_combined)
            })
        })
        .collect()
}
pub fn alignment(info: &media::MediaInfo, index: u32) -> Result<String> {
    let origin =
        info.streams.iter().find(|s| s.codec_type == "video").context("No video")?.start_seconds;
    let stream = info
        .streams
        .iter()
        .find(|s| s.index == index && s.codec_type == "audio")
        .context("Missing audio stream")?;
    let offset = stream.start_seconds - origin;
    let prefix = if offset >= 0.0 {
        format!("asetpts=PTS-STARTPTS,adelay={}S:all=1", (offset * RATE as f64).round() as u64)
    } else {
        format!("atrim=start={:.9},asetpts=PTS-STARTPTS", -offset)
    };
    Ok(format!(
        "{prefix},aresample={RATE},aformat=sample_fmts=fltp:channel_layouts=stereo,apad,atrim=duration={:.9}",
        info.duration_seconds
    ))
}
pub fn extract_track(bin: &str, video: &Path, index: u32, dest: &Path) -> Result<()> {
    extract_track_cancellable(bin, video, index, dest, &AtomicBool::new(false))
}
fn extract_track_cancellable(
    bin: &str,
    video: &Path,
    index: u32,
    dest: &Path,
    cancel: &AtomicBool,
) -> Result<()> {
    let info = media::probe_cancellable(&crate::tools::ffprobe(), video, cancel)?;
    let out = super::process::output(
        Command::new(bin)
            .args(["-v", "error", "-nostdin", "-y", "-i"])
            .arg(video)
            .args([
                "-map",
                &format!("0:{index}"),
                "-af",
                &alignment(&info, index)?,
                "-c:a",
                "pcm_s16le",
                "-ar",
                "48000",
                "-ac",
                "2",
            ])
            .arg(dest),
        cancel,
        Duration::from_secs(300),
    )?;
    if !out.status.success() {
        bail!("Audio preparation failed: {}", String::from_utf8_lossy(&out.stderr));
    }
    Ok(())
}
/// Waveform overview resolution: one bucket per millisecond, capped at 20k buckets (160 KB per
/// envelope at the cap). Zooming resamples these cached buckets in memory; it never re-decodes
/// the track, and the resolution stays detailed on long clips instead of sharing 1024 buckets
/// across the entire duration.
const WAVEFORM_BUCKETS_PER_SECOND: f64 = 1_000.0;
const MAX_WAVEFORM_BUCKETS: usize = 20_000;

/// Downsamples a prepared WAV track into signed min/max and RMS envelopes for the timeline.
///
/// Values stay full-scale amplitudes (0..1 relative to digital full scale), never normalized
/// per track: dividing a track by its own peak turns an effectively silent noise floor into a
/// full-height waveform and hides how quiet one track is next to another. `min` and `max` start
/// at zero, like DAW peak views, so a bucket covering only one half of a wave still draws from
/// the baseline. RMS is accumulated in the energy domain from the loudest channel of each frame,
/// so hard-panned material reads at full strength and reductions combine by energy.
pub fn analyze_waveform(path: &Path) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
    let Ok(mut pcm) = crate::pcm::Pcm::open(path) else {
        return (vec![0.0], vec![0.0], vec![0.0]);
    };
    if pcm.frames == 0 {
        return (vec![0.0], vec![0.0], vec![0.0]);
    }
    let seconds = pcm.frames as f64 / f64::from(RATE);
    let buckets =
        ((seconds * WAVEFORM_BUCKETS_PER_SECOND).ceil() as usize).clamp(1, MAX_WAVEFORM_BUCKETS);
    let mut mins = vec![0.0_f32; buckets];
    let mut maxs = vec![0.0_f32; buckets];
    let mut energy = vec![0.0_f64; buckets];
    let mut counts = vec![0_u32; buckets];
    let mut frame = 0_u64;
    while frame < pcm.frames {
        let Ok(chunk) = pcm.read(frame, 8192) else { break };
        if chunk.is_empty() {
            break;
        }
        for (offset, sample) in chunk.iter().enumerate() {
            let index =
                ((frame + offset as u64) as u128 * buckets as u128 / pcm.frames as u128) as usize;
            let bucket = index.min(buckets - 1);
            let left = f64::from(sample[0]).clamp(-1.0, 1.0) as f32;
            let right = f64::from(sample[1]).clamp(-1.0, 1.0) as f32;
            let low = left.min(right);
            let high = left.max(right);
            if low < mins[bucket] {
                mins[bucket] = low;
            }
            if high > maxs[bucket] {
                maxs[bucket] = high;
            }
            let loudest = f64::from(left.abs().max(right.abs()));
            energy[bucket] += loudest * loudest;
            counts[bucket] = counts[bucket].saturating_add(1);
        }
        frame += chunk.len() as u64;
    }
    let max_peak =
        maxs.iter().copied().chain(mins.iter().map(|value| -value)).fold(0.0_f32, f32::max);
    if max_peak <= 1e-5 {
        return (vec![0.0; buckets], vec![0.0; buckets], vec![0.0; buckets]);
    }
    let mut rms = vec![0.0_f32; buckets];
    for ((((min, max), rms_value), &sum), &count) in mins
        .iter_mut()
        .zip(maxs.iter_mut())
        .zip(rms.iter_mut())
        .zip(energy.iter())
        .zip(counts.iter())
    {
        *min = (*min).clamp(-1.0, 0.0);
        *max = (*max).clamp(0.0, 1.0);
        let peak = (-*min).max(*max);
        *rms_value = if count > 0 {
            let mean_square = sum / f64::from(count);
            (mean_square.sqrt() as f32).min(peak).clamp(0.0, 1.0)
        } else {
            0.0
        };
    }
    (mins, maxs, rms)
}

pub fn prepare(path: &Path, id: &str) -> Result<PreparedClip> {
    prepare_cancellable(path, id, &AtomicBool::new(false))
}
pub fn prepare_cancellable(path: &Path, id: &str, cancel: &AtomicBool) -> Result<PreparedClip> {
    prepare_media(path, id, cancel, true)
}

/// The prepared viewer playback tracks now also include cached waveform peaks.
pub fn prepare_playback(path: &Path, id: &str, cancel: &AtomicBool) -> Result<PreparedClip> {
    prepare_media(path, id, cancel, true)
}

fn prepare_media(
    path: &Path,
    id: &str,
    cancel: &AtomicBool,
    with_peaks: bool,
) -> Result<PreparedClip> {
    let info = media::probe_cancellable(&crate::tools::ffprobe(), path, cancel)?;
    let video = info.streams.iter().find(|s| s.codec_type == "video").context("No video stream")?;
    if !info.duration_seconds.is_finite() || info.duration_seconds <= 0.0 {
        bail!("Invalid recording duration");
    }
    let clip_metadata = library::Library::read_metadata(path);
    let file_metadata = std::fs::metadata(path)?;
    let stamp = format!(
        "{}-{}",
        file_metadata.len(),
        file_metadata.modified()?.duration_since(std::time::UNIX_EPOCH)?.as_nanos()
    );
    // IDs are not paths. Hash arbitrary imported IDs before using them in a cache path.
    let hash = id
        .bytes()
        .fold(0xcbf29ce484222325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3));
    let folder = editor_cache_dir()?.join(format!("{hash:x}-{stamp}"));
    std::fs::create_dir_all(&folder)?;
    let mut tracks = Vec::new();
    for audio in independent_streams(path, &info) {
        if cancel.load(Ordering::SeqCst) {
            bail!("Audio preparation cancelled");
        }
        let wav = folder.join(format!("{}.wav", audio.index));
        if !wav.exists() {
            let temp = folder.join(format!("{}.tmp.wav", storage::new_clip_id()));
            if let Err(error) =
                extract_track_cancellable(&crate::tools::ffmpeg(), path, audio.index, &temp, cancel)
            {
                let _ = std::fs::remove_file(&temp);
                return Err(error);
            }
            if let Err(error) = storage::promote(&temp, &wav) {
                let _ = std::fs::remove_file(&temp);
                if !wav.is_file() {
                    return Err(error);
                }
            }
        }
        let (min, max, rms) =
            if with_peaks { analyze_waveform(&wav) } else { (Vec::new(), Vec::new(), Vec::new()) };
        let label = clip_metadata
            .as_ref()
            .and_then(|metadata| {
                metadata.audio_tracks.iter().find(|track| track.stream_index == audio.index)
            })
            .map(|track| library::audio_track_label(&track.label))
            .filter(|label| !label.trim().is_empty())
            .map(str::to_string)
            .or_else(|| {
                audio
                    .title
                    .as_deref()
                    .map(library::audio_track_label)
                    .filter(|label| !label.trim().is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| format!("Audio {}", audio.index));
        tracks.push(PreparedTrack {
            stream_index: audio.index,
            label,
            audio_path: wav.to_string_lossy().into(),
            duration_seconds: info.duration_seconds,
            min,
            max,
            rms,
        });
    }
    Ok(PreparedClip {
        clip_id: id.into(),
        path: path.to_string_lossy().into(),
        duration_seconds: info.duration_seconds,
        width: video.width.unwrap_or(0),
        height: video.height.unwrap_or(0),
        tracks,
    })
}

pub fn export(bin: &str, input: &Path, edits: &EditModel, dest: &Path) -> Result<f64> {
    export_cancellable(bin, input, edits, dest, Arc::new(AtomicBool::new(false)), |_| {})
}
pub fn export_cancellable(
    bin: &str,
    input: &Path,
    model: &EditModel,
    dest: &Path,
    cancel: Arc<AtomicBool>,
    progress: impl Fn(f64),
) -> Result<f64> {
    let info = media::probe_cancellable(&crate::tools::ffprobe(), input, &cancel)?;
    edits::validate(
        model,
        info.duration_seconds,
        &independent_streams(input, &info).iter().map(|s| s.index).collect::<Vec<_>>(),
    )?;
    if dest.exists() || input.canonicalize()? == dest.canonicalize().unwrap_or_default() {
        bail!("Destination already exists; original/export kept unchanged");
    }
    let parent = dest.parent().context("Missing export folder")?;
    std::fs::create_dir_all(parent)?;
    let temp = parent.join(format!(".{}.partial.mp4", library::new_clip_id()));
    let mut filter = format!(
        "[0:v:0]trim=start={:.9}:end={:.9},setpts=PTS-STARTPTS[v];",
        model.trim_start, model.trim_end
    );
    let mut count = 0;
    let mut inputs = String::new();
    for track in &model.tracks {
        if track.muted {
            continue;
        }
        filter.push_str(&format!(
            "[0:{}]{},atrim=start={:.9}:end={:.9},asetpts=PTS-STARTPTS{}[a{count}];",
            track.stream_index,
            alignment(&info, track.stream_index)?,
            model.trim_start,
            model.trim_end,
            project::track_audio_filters(Some(track), 0.0)
        ));
        inputs.push_str(&format!("[a{count}]"));
        count += 1;
    }
    if count == 0 {
        filter.push_str(&format!(
            "anullsrc=r={RATE}:cl=stereo,atrim=duration={:.9}[mix]",
            model.duration()
        ));
    } else {
        filter.push_str(&format!("{inputs}amix=inputs={count}:normalize=0:duration=longest:dropout_transition=0,aeval='clip(val(0),-1,1)|clip(val(1),-1,1)',aformat=channel_layouts=stereo[mix]"));
    }
    let mut child = super::process::OwnedChild::spawn(
        Command::new(bin)
            .args(["-v", "error", "-nostdin", "-n", "-i"])
            .arg(input)
            .args([
                "-filter_complex",
                &filter,
                "-map",
                "[v]",
                "-map",
                "[mix]",
                "-c:v",
                "libx264",
                "-threads",
                "2",
                "-preset",
                "veryfast",
                "-crf",
                "20",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-b:a",
                "192k",
                "-movflags",
                "+faststart",
                "-progress",
                "pipe:1",
            ])
            .arg(&temp)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )?;
    let output = child.stdout.take().context("Missing progress pipe")?;
    let errors = child.stderr.take().context("Missing stderr")?;
    let duration = model.duration();
    let (tx, rx) = std::sync::mpsc::sync_channel(8);
    let reader = std::thread::spawn(move || {
        use std::io::BufRead;
        for line in std::io::BufReader::new(output).lines().map_while(Result::ok) {
            if let Some(s) = line.strip_prefix("out_time_us=")
                && let Ok(us) = s.parse::<f64>()
            {
                let _ = tx.try_send((us / 1e6 / duration).clamp(0.0, 1.0));
            }
        }
    });
    let stderr = std::thread::spawn(move || {
        use std::io::Read;
        let mut text = String::new();
        let _ = errors.take(65536).read_to_string(&mut text);
        text
    });
    let status = loop {
        for fraction in rx.try_iter() {
            progress(fraction);
        }
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            let _ = stderr.join();
            let _ = std::fs::remove_file(&temp);
            bail!("Export cancelled; original untouched");
        }
        if let Some(status) = child.try_wait()? {
            break status;
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    let _ = reader.join();
    let error = stderr.join().unwrap_or_default();
    if !status.success() {
        let _ = std::fs::remove_file(&temp);
        bail!("Export failed: {error}");
    }
    let result = match media::probe_cancellable(&crate::tools::ffprobe(), &temp, &cancel) {
        Ok(result) => result,
        Err(error) => {
            let _ = std::fs::remove_file(&temp);
            return Err(error);
        }
    };
    if (result.duration_seconds - model.duration()).abs() > 0.2
        || result.video_streams().len() != 1
        || result.audio_streams().len() != 1
    {
        bail!("Export validation failed; temporary file preserved at {}", temp.display());
    }
    if cancel.load(Ordering::SeqCst) {
        let _ = std::fs::remove_file(&temp);
        bail!("Export cancelled; original untouched");
    }
    storage::promote(&temp, dest)?;
    progress(1.0);
    Ok(result.duration_seconds)
}

/// Stitches recordings into one file.
///
/// Every input must show the same picture and the same number of audio tracks; the clips
/// of one recording session do. The audio tracks keep their order, so a session's combined
/// mix stays a combined mix. The recordings themselves are never modified.
pub fn montage(
    bin: &str,
    clips: &[PathBuf],
    dest: &Path,
    cancel: Arc<AtomicBool>,
    progress: impl Fn(f64),
) -> Result<f64> {
    let pros: Vec<media::MediaInfo> = clips
        .iter()
        .map(|path| media::probe_cancellable(&crate::tools::ffprobe(), path, &cancel))
        .collect::<Result<Vec<_>>>()?;
    if clips.len() < 2 {
        bail!("A montage needs at least two clips");
    }
    let first = &pros[0];
    let videos = first.video_streams().len();
    let tracks = first.audio_streams().len();
    let partition =
        independent_streams(&clips[0], first).iter().map(|s| s.index).collect::<Vec<_>>();
    for (probe, path) in pros.iter().zip(clips.iter()) {
        if probe.video_streams().len() != videos
            || probe.audio_streams().len() != tracks
            || independent_streams(path, probe).iter().map(|s| s.index).collect::<Vec<_>>()
                != partition
            || probe.video_streams().iter().map(|s| (s.width, s.height)).collect::<Vec<_>>()
                != first.video_streams().iter().map(|s| (s.width, s.height)).collect::<Vec<_>>()
            || probe.video_streams().iter().map(|s| s.index).collect::<Vec<_>>()
                != first.video_streams().iter().map(|s| s.index).collect::<Vec<_>>()
        {
            bail!("The montage needs clips of the exact same shape; {} differs", path.display());
        }
    }
    for (probe, path) in pros.iter().zip(clips.iter()) {
        if !probe.duration_seconds.is_finite() || probe.duration_seconds <= 0.0 {
            bail!("{} has no measurable duration", path.display());
        }
    }
    let parent = dest.parent().context("Missing destination folder")?;
    std::fs::create_dir_all(parent)?;
    let list = parent.join(format!(".{}-partial.txt", library::new_clip_id()));
    let concat = clips
        .iter()
        .map(|path| {
            let text = path.display().to_string().replace('\'', "'\\''");
            format!("file '{text}'\n")
        })
        .collect::<String>();
    std::fs::write(&list, concat)?;
    let temp = parent.join(format!(".{}.partial.mp4", library::new_clip_id()));
    let total: f64 = pros.iter().map(|probe| probe.duration_seconds).sum();
    let run = super::process::OwnedChild::spawn(
        Command::new(bin)
            .args(["-v", "error", "-nostdin", "-y", "-f", "concat", "-safe", "0", "-i"])
            .arg(&list)
            // Without -map the default stream selection would drop every audio stream but
            // one; a session's own mix must survive the stitch unchanged.
            .args([
                "-map",
                "0",
                "-c:v",
                "libx264",
                "-threads",
                "2",
                "-preset",
                "veryfast",
                "-crf",
                "20",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-b:a",
                "192k",
                "-movflags",
                "+faststart",
                "-progress",
                "pipe:1",
            ])
            .arg(&temp)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    );
    if run.is_err() {
        let _ = std::fs::remove_file(&list);
    }
    let mut child = run.context("ffmpeg could not start")?;
    let output = child.stdout.take().context("Missing progress pipe")?;
    let errors = child.stderr.take().context("Missing stderr")?;
    let (tx, rx) = std::sync::mpsc::sync_channel(8);
    let reader = std::thread::spawn(move || {
        use std::io::BufRead;
        for line in std::io::BufReader::new(output).lines().map_while(Result::ok) {
            if let Some(s) = line.strip_prefix("out_time_us=")
                && let Ok(us) = s.parse::<f64>()
            {
                let _ = tx.try_send((us / 1e6 / total.max(0.001)).clamp(0.0, 1.0));
            }
        }
    });
    let stderr_reader = std::thread::spawn(move || {
        use std::io::Read;
        let mut text = String::new();
        let _ = errors.take(65536).read_to_string(&mut text);
        text
    });
    let status = loop {
        for fraction in rx.try_iter() {
            progress(fraction);
        }
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            let _ = stderr_reader.join();
            let _ = std::fs::remove_file(&temp);
            let _ = std::fs::remove_file(&list);
            bail!("Montage cancelled; original clips untouched");
        }
        if let Some(status) = child.try_wait()? {
            break status;
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    let _ = reader.join();
    let error = stderr_reader.join().unwrap_or_default();
    let _ = std::fs::remove_file(&list);
    if !status.success() {
        let _ = std::fs::remove_file(&temp);
        bail!("Montage failed: {error}");
    }
    let result = match media::probe_cancellable(&crate::tools::ffprobe(), &temp, &cancel) {
        Ok(result) => result,
        Err(error) => {
            let _ = std::fs::remove_file(&temp);
            return Err(error);
        }
    };
    if result.duration_seconds < total - 2.0
        || result.video_streams().len() != videos
        || result.audio_streams().len() != tracks
    {
        bail!("Montage validation failed; temporary file kept at {}", temp.display());
    }
    if cancel.load(Ordering::SeqCst) {
        let _ = std::fs::remove_file(&temp);
        bail!("Montage cancelled; original clips untouched");
    }
    storage::promote(&temp, dest)?;
    if let Some(original) = library::Library::read_metadata(&clips[0]) {
        let mut metadata =
            library::metadata_for(&library::new_clip_id(), &result, &[], original.game.as_deref());
        for (track, source) in metadata.audio_tracks.iter_mut().zip(&original.audio_tracks) {
            track.is_combined = source.is_combined;
            track.source_id = source.source_id.clone();
            track.label = library::audio_track_label(&source.label).to_string();
        }
        if let Some(root) = library::catalog_root_for(&clips[0]) {
            library::Library::new(root).write_metadata(dest, &metadata)?;
        }
    }
    progress(1.0);
    Ok(result.duration_seconds)
}
pub fn thumbnail(bin: &str, input: &Path, at: f64, dest: &Path) -> Result<()> {
    frame(bin, input, at, dest, 320)
}
/// One still of a recording, scaled to `width` pixels of at most this width.
pub fn frame(bin: &str, input: &Path, at: f64, dest: &Path, width: u32) -> Result<()> {
    frame_cancellable(bin, input, at, dest, width, &AtomicBool::new(false))
}
pub fn frame_cancellable(
    bin: &str,
    input: &Path,
    at: f64,
    dest: &Path,
    width: u32,
    cancel: &AtomicBool,
) -> Result<()> {
    let parent = dest.parent().context("Missing thumbnail folder")?;
    std::fs::create_dir_all(parent)?;
    let temp = parent.join(format!(".{}.partial.png", library::new_clip_id()));
    let result = (|| {
        let out = super::process::output(
            Command::new(bin)
                .args(["-v", "error", "-nostdin", "-y", "-ss", &at.to_string(), "-i"])
                .arg(input)
                .args(["-frames:v", "1", "-vf", &format!("scale={width}:-2")])
                .arg(&temp),
            cancel,
            Duration::from_secs(30),
        )?;
        if !out.status.success() {
            bail!("Thumbnail decoding failed");
        }
        if cancel.load(Ordering::SeqCst) {
            bail!("Thumbnail decoding cancelled");
        }
        storage::promote(&temp, dest)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_stereo_wav(path: &Path, frames: &[(i16, i16)]) {
        let data_len = (frames.len() * 4) as u32;
        let mut bytes = Vec::with_capacity(44 + data_len as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&48_000u32.to_le_bytes());
        bytes.extend_from_slice(&(48_000u32 * 4).to_le_bytes());
        bytes.extend_from_slice(&4u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for (left, right) in frames {
            bytes.extend_from_slice(&left.to_le_bytes());
            bytes.extend_from_slice(&right.to_le_bytes());
        }
        std::fs::write(path, bytes).expect("write test WAV");
    }

    fn temp_wav() -> PathBuf {
        std::env::temp_dir()
            .join(format!("laqtah-waveform-{}.wav", laqtah_storage::storage::new_clip_id()))
    }

    #[test]
    fn analyze_waveform_keeps_full_scale_amplitudes_instead_of_amplifying_noise() {
        let path = temp_wav();
        write_stereo_wav(&path, &vec![(16, -16); 4_800]);
        let (mins, maxs, rms) = analyze_waveform(&path);
        let max_peak = maxs.iter().copied().fold(0.0_f32, f32::max);
        let max_rms = rms.iter().copied().fold(0.0_f32, f32::max);
        assert!(max_peak > 0.0);
        assert!(max_peak < 0.01, "quiet noise must not be normalized to full height: {max_peak}");
        assert!(max_rms <= max_peak + 1e-6);
        assert!(mins.iter().all(|value| *value <= 0.0));
        assert!(maxs.iter().all(|value| *value >= 0.0));

        write_stereo_wav(&path, &vec![(0, 0); 4_800]);
        let (mins, maxs, rms) = analyze_waveform(&path);
        assert!(mins.iter().all(|value| *value == 0.0));
        assert!(maxs.iter().all(|value| *value == 0.0));
        assert!(rms.iter().all(|value| *value == 0.0));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn analyze_waveform_tracks_real_signal_levels() {
        let path = temp_wav();
        write_stereo_wav(&path, &vec![(16_384, 16_384); 4_800]);
        let (mins, maxs, rms) = analyze_waveform(&path);
        let max_peak = maxs.iter().copied().fold(0.0_f32, f32::max);
        let max_rms = rms.iter().copied().fold(0.0_f32, f32::max);
        assert!((max_peak - 0.5).abs() < 0.02, "unexpected peak {max_peak}");
        assert!((max_rms - 0.5).abs() < 0.02, "unexpected rms {max_rms}");
        assert!(
            mins.iter().all(|value| *value <= 0.0),
            "a positive-only test signal anchors its columns at the baseline"
        );
        let _ = std::fs::remove_file(path);
    }
}
