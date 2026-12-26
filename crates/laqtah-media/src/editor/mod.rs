//! Cached audio/peaks and safe mixed exports. The same alignment and mix rules drive preview.
use crate::library;
use crate::{
    edits, media,
    pcm::{Pcm, RATE},
};
use anyhow::{Context, Result, bail};
pub use laqtah_contract::ProbeSummary;
use laqtah_contract::{EditModel, PreparedClip, PreparedTrack, TrackEdit};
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
pub const TRACK_SAMPLE_RATE: u32 = RATE;
pub const PEAKS_PER_SECOND: f32 = 100.0;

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
pub fn peaks(wav: &Path, rate: f32) -> Result<Vec<[f32; 2]>> {
    peaks_cancellable(wav, rate, &AtomicBool::new(false))
}
fn peaks_cancellable(wav: &Path, rate: f32, cancel: &AtomicBool) -> Result<Vec<[f32; 2]>> {
    if !rate.is_finite() || !(1.0..=200.0).contains(&rate) {
        bail!("Invalid peak resolution");
    }
    let mut pcm = Pcm::open(wav)?;
    let bucket = (RATE as f32 / rate).round() as usize;
    let mut result = Vec::new();
    let mut frame = 0;
    while frame < pcm.frames {
        if cancel.load(Ordering::SeqCst) {
            bail!("Audio preparation cancelled");
        }
        let data = pcm.read(frame, bucket * 64)?;
        if data.is_empty() {
            break;
        }
        for block in data.chunks(bucket) {
            let mut lo = 0.0_f32;
            let mut hi = 0.0_f32;
            for pair in block {
                for sample in pair {
                    lo = lo.min(*sample);
                    hi = hi.max(*sample);
                }
            }
            result.push([lo, hi]);
        }
        frame += data.len() as u64;
    }
    Ok(result)
}
pub fn prepare(
    path: &Path,
    id: &str,
    sources: &[(String, laqtah_contract::AudioSourceKind)],
) -> Result<PreparedClip> {
    prepare_cancellable(path, id, sources, &AtomicBool::new(false))
}
pub fn prepare_cancellable(
    path: &Path,
    id: &str,
    sources: &[(String, laqtah_contract::AudioSourceKind)],
    cancel: &AtomicBool,
) -> Result<PreparedClip> {
    prepare_media(path, id, sources, true, cancel)
}

/// Prepares playback tracks without generating editor waveforms or a thumbnail.
pub fn prepare_playback(path: &Path, id: &str, cancel: &AtomicBool) -> Result<PreparedClip> {
    prepare_media(path, id, &[], false, cancel)
}

fn prepare_media(
    path: &Path,
    id: &str,
    sources: &[(String, laqtah_contract::AudioSourceKind)],
    waveforms: bool,
    cancel: &AtomicBool,
) -> Result<PreparedClip> {
    let info = media::probe_cancellable(&crate::tools::ffprobe(), path, cancel)?;
    let video = info.streams.iter().find(|s| s.codec_type == "video").context("No video stream")?;
    if !info.duration_seconds.is_finite() || info.duration_seconds <= 0.0 {
        bail!("Invalid recording duration");
    }
    if waveforms && info.duration_seconds > 3600.0 {
        bail!("The quick editor supports recordings up to one hour");
    }
    let metadata = std::fs::metadata(path)?;
    let stamp = format!(
        "{}-{}",
        metadata.len(),
        metadata.modified()?.duration_since(std::time::UNIX_EPOCH)?.as_nanos()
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
        let peaks_path = folder.join(format!("{}.peaks.json", audio.index));
        let peak_rate = (32000.0 / info.duration_seconds as f32).clamp(1.0, PEAKS_PER_SECOND);
        let values = if waveforms {
            match storage::read_json(&peaks_path) {
                Ok(p) => p,
                Err(_) => {
                    let p = peaks_cancellable(&wav, peak_rate, cancel)?;
                    storage::write_json(&peaks_path, &p)?;
                    p
                }
            }
        } else {
            Vec::new()
        };
        // The sidecar names the source that was recorded into this track; the kinds are
        // what the engine reported, so the editor can tell a microphone from a loopback.
        let known_sources = library::Library::read_metadata(path);
        let track_source = |index: u32| -> Option<laqtah_contract::AudioSourceKind> {
            let sidecar = known_sources.as_ref()?;
            let source_id = sidecar
                .audio_tracks
                .iter()
                .find(|track| track.stream_index == index && !track.is_combined)?
                .source_id
                .clone()?;
            sources.iter().find(|(known, _)| *known == source_id).map(|(_, kind)| *kind)
        };
        tracks.push(PreparedTrack {
            stream_index: audio.index,
            label: audio
                .title
                .as_deref()
                .map(library::audio_track_label)
                .map(str::to_string)
                .unwrap_or_else(|| format!("Audio {}", audio.index)),
            audio_path: wav.to_string_lossy().into(),
            peaks: values,
            peaks_per_second: peak_rate,
            duration_seconds: info.duration_seconds,
            source_kind: track_source(audio.index),
        });
    }
    let thumb = folder.join("thumbnail.png");
    if waveforms && !thumb.exists() {
        let _ = frame_cancellable(&crate::tools::ffmpeg(), path, 0.0, &thumb, 320, cancel);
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
    // The ducking preset: while the microphone is loud, the game audio is pressed by the
    // mic through a key-driven compressor, and both are mixed again afterwards. The mix
    // below only ducks when a real key exists and something is left to duck.
    let duck = model.duck_under_mic
        && model.duck_stream_index != 0
        && model
            .tracks
            .iter()
            .any(|track| track.stream_index == model.duck_stream_index && !track.muted)
        && model
            .tracks
            .iter()
            .any(|track| track.stream_index != model.duck_stream_index && !track.muted);
    let mut count = 0;
    let mut inputs = String::new();
    let mut key_written = false;
    for track in &model.tracks {
        if track.muted {
            continue;
        }
        if duck && track.stream_index == model.duck_stream_index {
            if !key_written {
                filter.push_str(&format!(
                    "[0:{}]{},atrim=start={:.9}:end={:.9},asetpts=PTS-STARTPTS,volume={}dB[mica];",
                    track.stream_index,
                    alignment(&info, track.stream_index)?,
                    model.trim_start,
                    model.trim_end,
                    track.gain_db
                ));
                filter.push_str("[mica]asplit=2[mickey][micmix];");
                key_written = true;
            }
            continue;
        }
        filter.push_str(&format!(
            "[0:{}]{},atrim=start={:.9}:end={:.9},asetpts=PTS-STARTPTS,volume={}dB[a{count}];",
            track.stream_index,
            alignment(&info, track.stream_index)?,
            model.trim_start,
            model.trim_end,
            track.gain_db
        ));
        inputs.push_str(&format!("[a{count}]"));
        count += 1;
    }
    if count == 0 {
        filter.push_str(&format!(
            "anullsrc=r={RATE}:cl=stereo,atrim=duration={:.9}[mix]",
            model.duration()
        ));
    } else if key_written {
        filter.push_str(&format!(
            "{inputs}amix=inputs={count}:normalize=0:duration=longest:dropout_transition=0[game];"
        ));
        filter.push_str(
            "[game][mickey]sidechaincompress=threshold=0.025:ratio=12:attack=8:release=350[ducked];",
        );
        filter.push_str("[ducked][micmix]amix=inputs=2:normalize=0:duration=longest:dropout_transition=0,aeval='clip(val(0),-1,1)|clip(val(1),-1,1)',aformat=channel_layouts=stereo[mix]");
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
pub fn gain_of(edits: &EditModel, index: u32) -> TrackEdit {
    edits.tracks.iter().find(|t| t.stream_index == index).cloned().unwrap_or(TrackEdit {
        stream_index: index,
        gain_db: 0.0,
        muted: false,
    })
}
