//! Native bounded preview. Audio's consumed sample count is the transport clock.
mod audio;
mod video;
use anyhow::{Context, Result};
use laqtah_contract::{PreparedClip, TrackEdit};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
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
        let video = video::Video::start(&clip, 0.0)?;
        Ok(Self {
            clip,
            audio: None,
            volume: 1.0,
            video,
            position: 0.0,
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
        if self.playing && now >= self.clip.duration_seconds {
            self.pause();
        }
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

/// Decodes a small RGBA still for the viewer timeline, preserving the clip's aspect ratio.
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
