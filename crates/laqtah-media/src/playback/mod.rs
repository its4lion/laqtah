//! Native bounded preview. Audio's consumed sample count is the transport clock.
mod audio;
mod video;
use crate::process::OwnedChild;
use anyhow::{Context, Result};
pub use audio::{Audio, TimelineAudio, TimelineClip};
use laqtah_contract::{PreparedClip, TrackEdit};
use std::{
    io::Read,
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{RecvTimeoutError, sync_channel},
    },
    time::{Duration, Instant},
};
pub use video::Picture;

pub struct Player {
    clip: PreparedClip,
    audio: Option<audio::Audio>,
    volume: f32,
    video: video::Video,
    position: f64,
    playing: bool,
    started: Instant,
    pending: Option<Picture>,
    pub picture: Option<Arc<Picture>>,
    pub error: Option<String>,
}
impl Player {
    pub fn open(clip: PreparedClip) -> Result<Self> {
        Self::open_at(clip, 0.0)
    }

    /// Opens the clip at `seconds` without starting two redundant decoders.
    pub fn open_at(clip: PreparedClip, seconds: f64) -> Result<Self> {
        let seconds = if seconds.is_finite() {
            seconds.clamp(0.0, clip.duration_seconds.max(0.0))
        } else {
            0.0
        };
        let video = video::Video::start(&clip, seconds)?;
        Ok(Self {
            clip,
            audio: None,
            volume: 1.0,
            video,
            position: seconds,
            playing: false,
            started: Instant::now(),
            pending: None,
            picture: None,
            error: None,
        })
    }
    pub fn play(&mut self, edits: &[TrackEdit]) -> Result<()> {
        if self.audio.is_none() && !self.clip.tracks.is_empty() {
            self.audio = Some(audio::Audio::new(&self.clip)?);
        }
        self.mix(edits);
        if let Some(audio) = &mut self.audio {
            audio.set_volume(self.volume);
            audio.seek(self.position);
            audio.play()?;
        }
        self.started = Instant::now();
        self.playing = true;
        Ok(())
    }
    /// Starts video-only playback and keeps the transport on its wall clock. The editor's
    /// independent timeline mixer supplies audio after Detach Audio.
    pub fn play_silent(&mut self) -> Result<()> {
        if let Some(audio) = &mut self.audio {
            audio.pause();
        }
        self.audio = None;
        self.started = Instant::now();
        self.playing = true;
        Ok(())
    }
    /// Shows the latest decoded frame at a source position without restarting the decoder.
    /// Used by timeline speed/reverse spans driven from the worker's wall clock.
    pub fn show_at(&mut self, seconds: f64) {
        let threshold = seconds + 1.0 / 60.0;
        loop {
            if self.pending.is_none() {
                self.pending = self.video.next();
            }
            let Some(frame) = self.pending.as_ref() else {
                break;
            };
            if frame.seconds > threshold && self.picture.is_some() {
                break;
            }
            let frame = self.pending.take().expect("pending frame exists");
            self.picture = Some(Arc::new(frame));
        }
        if let Some(error) = self.video.error() {
            self.error = Some(error);
        }
    }

    pub fn pause(&mut self) {
        self.position = self.position();
        if let Some(audio) = &mut self.audio {
            audio.pause();
        }
        self.playing = false;
    }
    pub fn seek(&mut self, seconds: f64) -> Result<()> {
        let seconds = seconds.clamp(0.0, self.clip.duration_seconds.max(0.0));
        self.video = video::Video::start(&self.clip, seconds)?;
        self.pending = None;
        self.picture = None;
        self.position = seconds;
        self.started = Instant::now();
        if let Some(audio) = &mut self.audio {
            audio.seek(seconds);
        }
        Ok(())
    }
    pub fn mix(&mut self, edits: &[TrackEdit]) {
        if let Some(audio) = &mut self.audio {
            audio.mix(edits);
        }
    }
    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
        if let Some(audio) = &mut self.audio {
            audio.set_volume(self.volume);
        }
    }
    pub fn position(&self) -> f64 {
        if !self.playing {
            return self.position;
        }
        self.audio
            .as_ref()
            .map(|a| a.position())
            .unwrap_or_else(|| self.position + self.started.elapsed().as_secs_f64())
            .min(self.clip.duration_seconds)
    }
    pub fn playing(&self) -> bool {
        self.playing
    }
    pub fn tick(&mut self) {
        let now = self.position();
        loop {
            if self.pending.is_none() {
                self.pending = self.video.next();
            }
            let Some(frame) = self.pending.as_ref() else {
                break;
            };
            if frame.seconds > now + 1.0 / 60.0 && self.picture.is_some() {
                break;
            }
            self.picture = self.pending.take().map(Arc::new);
        }
        // Span boundaries are owned by the timeline worker. `now` clamps at the clip end, so
        // the worker can see the source reach `span.end` and advance to the next span or gap.
        let audio_error = self.audio.as_ref().and_then(|audio| audio.error());
        if let Some(error) = audio_error {
            self.pause();
            self.error = Some(error);
        }
        if let Some(error) = self.video.error() {
            self.error = Some(error);
        }
    }
}

/// Shared cancellation is used by decoder and feeder threads, never by the UI through IPC.
struct Stop(Arc<AtomicBool>);
impl Stop {
    fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }
    fn stopped(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}
impl Clone for Stop {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl Drop for Player {
    fn drop(&mut self) {
        self.pause();
    }
}

pub fn decode_frame(bin: &str, path: &std::path::Path, position: f64) -> Result<Picture> {
    let info = crate::media::probe(&crate::tools::ffprobe(), path)?;
    let stream = info.video_streams().first().copied().context("No video")?;
    let width = stream.width.unwrap_or(0);
    let height = stream.height.unwrap_or(0);
    let output = std::process::Command::new(bin)
        .args(["-v", "error", "-ss", &position.to_string(), "-i"])
        .arg(path)
        .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgba", "-"])
        .output()?;
    anyhow::ensure!(
        output.status.success() && output.stdout.len() == width as usize * height as usize * 4,
        "Frame decoding failed"
    );
    Ok(Picture { width, height, seconds: position, rgba: output.stdout })
}

/// Decodes an image file (PNG, JPEG, WebP, …) into a scaled RGBA still for the editor preview.
pub fn decode_still(bin: &str, path: &std::path::Path) -> Result<Picture> {
    let info = crate::media::probe(&crate::tools::ffprobe(), path)?;
    let stream = info.video_streams().into_iter().next().context("No image stream")?;
    let width = stream.width.unwrap_or(0);
    let height = stream.height.unwrap_or(0);
    anyhow::ensure!(width > 0 && height > 0, "Invalid image dimensions");
    let target_width = (width.clamp(2, 1280) / 2 * 2).max(2);
    let target_height = ((f64::from(height) * f64::from(target_width) / f64::from(width)) / 2.0)
        .round()
        .max(1.0) as u32
        * 2;
    let output = std::process::Command::new(bin)
        .args(["-v", "error", "-nostdin", "-threads", "1", "-i"])
        .arg(path)
        .args([
            "-frames:v",
            "1",
            "-vf",
            &format!("scale={target_width}:{target_height}"),
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-",
        ])
        .output()?;
    anyhow::ensure!(
        output.status.success()
            && output.stdout.len() == target_width as usize * target_height as usize * 4,
        "Image decoding failed"
    );
    Ok(Picture { width: target_width, height: target_height, seconds: 0.0, rgba: output.stdout })
}

/// Decodes a small RGBA still for sampled library previews, preserving the clip's aspect ratio.
pub fn decode_timeline_frame(
    path: &std::path::Path,
    position: f64,
    cancel: &AtomicBool,
) -> Result<Picture> {
    const WIDTH: u32 = 192;
    const HEIGHT: u32 = 108;
    let filter = format!(
        "scale={WIDTH}:{HEIGHT}:force_original_aspect_ratio=decrease:force_divisible_by=2,\
         pad={WIDTH}:{HEIGHT}:(ow-iw)/2:(oh-ih)/2"
    );
    let output = crate::process::output(
        std::process::Command::new(crate::tools::ffmpeg())
            .args(["-v", "error", "-threads", "1", "-filter_threads", "1", "-ss"])
            .arg(position.to_string())
            .arg("-i")
            .arg(path)
            .args([
                "-an",
                "-frames:v",
                "1",
                "-vf",
                &filter,
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
                "-",
            ]),
        cancel,
        std::time::Duration::from_secs(10),
    )?;
    anyhow::ensure!(
        output.status.success() && output.stdout.len() == (WIDTH * HEIGHT * 4) as usize,
        "Timeline frame unavailable"
    );
    Ok(Picture { width: WIDTH, height: HEIGHT, seconds: position, rgba: output.stdout })
}

/// Target pixel dimensions for one viewer filmstrip sample: a 44-point filmstrip face at 3x,
/// aspect-preserved and capped on its longest side. No letterbox padding is baked in.
pub fn filmstrip_target_size(width: u32, height: u32) -> (u32, u32) {
    let aspect =
        if width > 0 && height > 0 { f64::from(width) / f64::from(height) } else { 16.0 / 9.0 };
    let aspect = aspect.clamp(0.25, 4.0);
    let mut sample_height = 132.0;
    let mut sample_width = sample_height * aspect;
    if sample_width > 320.0 {
        sample_height = 320.0 / aspect;
        sample_width = 320.0;
    }
    let even = |value: f64| -> u32 { ((value.max(2.0) / 2.0).round() * 2.0) as u32 };
    (even(sample_width), even(sample_height))
}

/// Above this many decoded pixel-frames, seeking to keyframes in parallel beats one full
/// sequential pass through the whole clip.
const KEYFRAME_FILMSTRIP_THRESHOLD: f64 = 8_000_000_000.0;

/// Decodes one filmstrip still with a fast input seek, either forcing the nearest keyframe or
/// decoding the exact frame. Nothing touches disk.
fn extract_filmstrip_frame(
    path: &std::path::Path,
    seconds: f64,
    width: u32,
    height: u32,
    cancel: &AtomicBool,
    keyframe_only: bool,
) -> Result<Vec<u8>> {
    let seconds = format!("{seconds:.3}");
    let filter = format!("scale={width}:{height}:flags=lanczos,setsar=1,format=rgba");
    let mut command = std::process::Command::new(crate::tools::ffmpeg());
    command.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-threads", "2"]);
    command.args(["-filter_threads", "1"]);
    if keyframe_only {
        command.args(["-skip_frame", "nokey"]);
    }
    command.args(["-ss", &seconds, "-i"]).arg(path).args([
        "-vf",
        &filter,
        "-frames:v",
        "1",
        "-an",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgba",
        "-",
    ]);
    let output = crate::process::output(&mut command, cancel, Duration::from_secs(15))?;
    let expected = width as usize * height as usize * 4;
    anyhow::ensure!(
        output.status.success() && output.stdout.len() == expected,
        "Timeline frame unavailable: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.stdout)
}

/// Extracts a long clip's filmstrip by seeking to the nearest keyframe in parallel: a few
/// hundred milliseconds instead of decoding every frame of a multi-minute recording.
#[allow(clippy::too_many_arguments)]
fn decode_filmstrip_keyframes<F>(
    path: &std::path::Path,
    start: f64,
    end: f64,
    count: usize,
    width: u32,
    height: u32,
    cancel: &AtomicBool,
    on_frame: &mut F,
) -> Result<()>
where
    F: FnMut(usize, Picture),
{
    // Four workers balance speed against transient FFmpeg memory on long recordings.
    let worker_count = std::thread::available_parallelism()
        .map_or(4, |parallel| parallel.get())
        .clamp(2, 4)
        .min(count);
    let next = AtomicUsize::new(0);
    let (sender, receiver) = sync_channel::<(usize, Result<Vec<u8>, String>)>(8);
    let mut first_error = None;
    let deadline = Instant::now() + Duration::from_secs(30);
    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            let sender = sender.clone();
            let next = &next;
            scope.spawn(move || {
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= count {
                        break;
                    }
                    let span = (end - start).max(1e-6);
                    let seconds = start + span * (index as f64 + 0.5) / count as f64;
                    let result =
                        match extract_filmstrip_frame(path, seconds, width, height, cancel, true) {
                            Ok(rgba) => Ok(rgba),
                            Err(error) if cancel.load(Ordering::Relaxed) => {
                                Err(format!("{error:#}"))
                            }
                            Err(_) => {
                                extract_filmstrip_frame(path, seconds, width, height, cancel, false)
                                    .map_err(|error| format!("{error:#}"))
                            }
                        };
                    if sender.send((index, result)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        let mut received = 0usize;
        while received < count {
            if cancel.load(Ordering::Relaxed) {
                first_error
                    .get_or_insert_with(|| "Media job cancelled; originals untouched".into());
                break;
            }
            if Instant::now() >= deadline {
                first_error.get_or_insert_with(|| "Media helper timed out".into());
                break;
            }
            match receiver.recv_timeout(Duration::from_millis(25)) {
                Ok((index, Ok(rgba))) => {
                    received += 1;
                    on_frame(
                        index,
                        Picture {
                            width,
                            height,
                            seconds: start
                                + (end - start).max(1e-6) * (index as f64 + 0.5) / count as f64,
                            rgba,
                        },
                    );
                }
                Ok((_, Err(error))) => {
                    received += 1;
                    first_error.get_or_insert(error);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    if received < count {
                        first_error.get_or_insert_with(|| "Timeline frames unavailable".into());
                    }
                    break;
                }
            }
        }
    });
    if let Some(error) = first_error {
        anyhow::bail!("{error}");
    }
    Ok(())
}

/// Decodes the viewer filmstrip in one sequential FFmpeg pass, handing each frame to `on_frame`
/// as soon as it lands. Samples are midpoint timestamps and nothing touches disk.
#[allow(clippy::too_many_arguments)]
pub fn decode_filmstrip<F>(
    path: &std::path::Path,
    duration: f64,
    count: usize,
    clip_width: u32,
    clip_height: u32,
    fps: u32,
    cancel: &AtomicBool,
    on_frame: F,
) -> Result<()>
where
    F: FnMut(usize, Picture),
{
    decode_filmstrip_range(
        path,
        0.0,
        duration,
        count,
        clip_width,
        clip_height,
        fps,
        cancel,
        on_frame,
    )
}

/// Decodes a filmstrip covering the source range `start..end`. Editors use this so a clip
/// trimmed to a few seconds of a long recording still shows frames from that kept range
/// instead of repeating the first full-recording sample.
#[allow(clippy::too_many_arguments)]
pub fn decode_filmstrip_range<F>(
    path: &std::path::Path,
    start: f64,
    end: f64,
    count: usize,
    clip_width: u32,
    clip_height: u32,
    fps: u32,
    cancel: &AtomicBool,
    mut on_frame: F,
) -> Result<()>
where
    F: FnMut(usize, Picture),
{
    let duration = end - start;
    if count == 0 || !start.is_finite() || !end.is_finite() || duration <= 0.0 {
        anyhow::bail!("Timeline frames unavailable");
    }
    let (width, height) = filmstrip_target_size(clip_width, clip_height);
    let pixel_frames = duration
        * f64::from(fps.max(1))
        * f64::from(clip_width.max(1))
        * f64::from(clip_height.max(1));
    if pixel_frames > KEYFRAME_FILMSTRIP_THRESHOLD {
        return decode_filmstrip_keyframes(
            path,
            start,
            end,
            count,
            width,
            height,
            cancel,
            &mut on_frame,
        );
    }
    let stream_fps = count as f64 / duration;
    let start_time = 0.5 * duration / count as f64;
    let filter = format!(
        "fps={stream_fps:.8}:start_time={start_time:.6},scale={width}:{height}:flags=lanczos,\
         setsar=1,format=rgba"
    );
    let mut command = std::process::Command::new(crate::tools::ffmpeg());
    command.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
    if start > 0.0 {
        command.args(["-ss", &format!("{start:.6}")]);
    }
    command.arg("-i").arg(path).args(["-t", &format!("{duration:.6}"), "-vf", &filter]);
    command
        .args(["-frames:v"])
        .arg(count.to_string())
        .args(["-an", "-f", "rawvideo", "-pix_fmt", "rgba", "-"]);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = OwnedChild::spawn(&mut command)?;
    let stdout = child.stdout.take().context("Missing helper output")?;
    let stderr = child.stderr.take().context("Missing helper errors")?;
    let stderr_reader = std::thread::spawn(move || {
        let mut errors = Vec::new();
        let _ = stderr.take(65_536).read_to_end(&mut errors);
        errors
    });
    let frame_bytes = width as usize * height as usize * 4;
    let (frames, received) = sync_channel::<Vec<u8>>(2);
    let stdout_reader =
        std::thread::Builder::new().name("filmstrip-frames".into()).spawn(move || {
            let mut stdout = stdout;
            for _ in 0..count {
                let mut rgba = vec![0u8; frame_bytes];
                if stdout.read_exact(&mut rgba).is_err() {
                    return;
                }
                if frames.send(rgba).is_err() {
                    return;
                }
            }
        })?;
    let deadline = Instant::now() + Duration::from_secs(30);
    for index in 0..count {
        let rgba = loop {
            if cancel.load(Ordering::Relaxed) {
                anyhow::bail!("Media job cancelled; originals untouched");
            }
            if Instant::now() >= deadline {
                anyhow::bail!("Media helper timed out");
            }
            match received.recv_timeout(Duration::from_millis(25)) {
                Ok(rgba) => break rgba,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    anyhow::bail!("Timeline frames unavailable");
                }
            }
        };
        on_frame(
            index,
            Picture {
                width,
                height,
                seconds: start + duration * (index as f64 + 0.5) / count as f64,
                rgba,
            },
        );
    }
    let status = child.wait().context("Timeline decode failed")?;
    let stderr = stderr_reader.join().unwrap_or_default();
    let _ = stdout_reader.join();
    anyhow::ensure!(
        status.success(),
        "Timeline frames unavailable: {}",
        String::from_utf8_lossy(&stderr).trim()
    );
    Ok(())
}

#[cfg(test)]
mod image_tests {
    use super::*;

    #[test]
    fn decode_still_reads_a_png_as_rgba() -> Result<()> {
        let path = std::env::temp_dir()
            .join(format!("laqtah-still-{}.png", laqtah_storage::storage::new_clip_id()));
        let result: Result<()> = (|| {
            let status = std::process::Command::new("ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-y",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=c=red:s=240x120",
                    "-frames:v",
                    "1",
                ])
                .arg(&path)
                .status()?;
            anyhow::ensure!(status.success(), "fixture ffmpeg failed");
            let picture = decode_still("ffmpeg", &path)?;
            assert_eq!((picture.width, picture.height), (240, 120));
            assert_eq!(picture.rgba.len(), 240 * 120 * 4);
            assert!(picture.rgba[0] > 180, "red channel stays red");
            Ok(())
        })();
        let _ = std::fs::remove_file(&path);
        result
    }
}
