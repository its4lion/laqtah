use super::*;
use crate::pcm::{Pcm, RATE};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::{collections::VecDeque, path::PathBuf, time::Duration};
const BLOCK: usize = 1024;
struct Chunk {
    tracks: Vec<Vec<[f32; 2]>>,
    at: usize,
}
struct State {
    queue: VecDeque<Chunk>,
    frame: u64,
    produced: u64,
    generation: u64,
    playing: bool,
    gains: Vec<f32>,
    mono: Vec<bool>,
    volume: f32,
    length: u64,
    error: Option<String>,
}
pub struct Audio {
    state: Arc<Mutex<State>>,
    stream: cpal::Stream,
    stop: Stop,
    indices: Vec<u32>,
}
impl Audio {
    pub fn new(clip: &PreparedClip) -> Result<Self> {
        let mut sources = clip
            .tracks
            .iter()
            .map(|t| Pcm::open(std::path::Path::new(&t.audio_path)))
            .collect::<Result<Vec<_>>>()?;
        let state = Arc::new(Mutex::new(State {
            queue: VecDeque::new(),
            frame: 0,
            produced: 0,
            generation: 0,
            playing: false,
            gains: vec![1.0; sources.len()],
            mono: vec![false; sources.len()],
            volume: 1.0,
            length: (clip.duration_seconds * RATE as f64) as u64,
            error: None,
        }));
        let device =
            cpal::default_host().default_output_device().context("No audio output device")?;
        let config = device
            .supported_output_configs()?
            .find(|c| {
                c.channels() == 2
                    && c.sample_format() == cpal::SampleFormat::F32
                    && c.min_sample_rate() <= RATE
                    && c.max_sample_rate() >= RATE
            })
            .context("Audio output does not support stereo 48 kHz float playback")?
            .with_sample_rate(RATE)
            .config();
        let shared = state.clone();
        let errors = state.clone();
        let stream = device.build_output_stream(
            config,
            move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
                out.fill(0.0);
                let Ok(mut s) = shared.try_lock() else {
                    return;
                };
                if !s.playing {
                    return;
                }
                for pair in out.as_chunks_mut::<2>().0 {
                    let Some(mut chunk) = s.queue.pop_front() else {
                        break;
                    };
                    for (i, track) in chunk.tracks.iter().enumerate() {
                        if let Some(frame) = track.get(chunk.at) {
                            let sample = if s.mono[i] {
                                let folded = (frame[0] + frame[1]) * 0.5;
                                [folded, folded]
                            } else {
                                *frame
                            };
                            pair[0] += sample[0] * s.gains[i];
                            pair[1] += sample[1] * s.gains[i];
                        }
                    }
                    pair[0] = pair[0].clamp(-1.0, 1.0) * s.volume;
                    pair[1] = pair[1].clamp(-1.0, 1.0) * s.volume;
                    chunk.at += 1;
                    s.frame += 1;
                    if chunk.at < BLOCK {
                        s.queue.push_front(chunk);
                    }
                    if s.frame >= s.length {
                        s.playing = false;
                        break;
                    }
                }
            },
            move |error| {
                if let Ok(mut s) = errors.lock() {
                    s.error = Some(error.to_string());
                    s.playing = false;
                }
            },
            None,
        )?;
        let stop = Stop::new();
        let cancel = stop.clone();
        let feed = state.clone();
        std::thread::Builder::new().name("preview-audio".into()).spawn(move || {
            while !cancel.stopped() {
                let work = feed.lock().ok().and_then(|s| {
                    if s.queue.len() < 12 && s.produced < s.length {
                        Some((s.produced, s.generation))
                    } else {
                        None
                    }
                });
                if let Some((frame, generation)) = work {
                    let tracks = sources
                        .iter_mut()
                        .map(|p| p.read(frame, BLOCK))
                        .collect::<Result<Vec<_>>>();
                    if let Ok(mut s) = feed.lock()
                        && s.generation == generation
                    {
                        match tracks {
                            Ok(tracks) => {
                                s.queue.push_back(Chunk { tracks, at: 0 });
                                s.produced += BLOCK as u64;
                            }
                            Err(error) => {
                                s.error = Some(error.to_string());
                                s.playing = false;
                                s.produced = s.length;
                            }
                        }
                    }
                } else {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        })?;
        Ok(Self {
            state,
            stream,
            stop,
            indices: clip.tracks.iter().map(|t| t.stream_index).collect(),
        })
    }
    pub fn play(&mut self) -> Result<()> {
        self.stream.play()?;
        if let Ok(mut s) = self.state.lock() {
            s.playing = true;
        }
        Ok(())
    }
    pub fn pause(&mut self) {
        if let Ok(mut s) = self.state.lock() {
            s.playing = false;
        }
        let _ = self.stream.pause();
    }
    pub fn seek(&mut self, seconds: f64) {
        if let Ok(mut s) = self.state.lock() {
            s.generation += 1;
            s.frame = (seconds * RATE as f64) as u64;
            s.produced = s.frame;
            s.queue.clear();
        }
    }
    pub fn mix(&mut self, edits: &[TrackEdit]) {
        if let Ok(mut s) = self.state.lock() {
            for (i, index) in self.indices.iter().enumerate() {
                match edits.iter().find(|t| t.stream_index == *index) {
                    Some(track) => {
                        s.gains[i] = if track.muted { 0.0 } else { track.volume.clamp(0.0, 2.0) };
                        s.mono[i] = track.mono;
                    }
                    None => {
                        s.gains[i] = 0.0;
                        s.mono[i] = false;
                    }
                }
            }
        }
    }
    pub fn set_volume(&mut self, volume: f32) {
        if let Ok(mut state) = self.state.lock() {
            state.volume = volume;
        }
    }
    pub fn position(&self) -> f64 {
        self.state.lock().map(|s| s.frame as f64 / RATE as f64).unwrap_or(0.0)
    }
    pub fn error(&self) -> Option<String> {
        self.state.lock().ok()?.error.clone()
    }
}
impl Drop for Audio {
    fn drop(&mut self) {
        self.stop.0.store(true, Ordering::Relaxed);
        self.pause();
    }
}

/// One scheduled audio clip for the editor's independent timeline mixer.
#[derive(Clone, Debug, PartialEq)]
pub struct TimelineClip {
    pub path: PathBuf,
    pub start: f64,
    pub end: f64,
    pub source_start: f64,
    pub source_end: f64,
    pub speed: f64,
    pub reverse: bool,
    pub volume: f32,
    /// Base gain from the recorded track's mix controls.
    pub track_volume: f32,
    /// Absolute-timeline volume automation keys from the recorded track.
    pub track_keyframes: Vec<laqtah_contract::AudioKeyframe>,
    /// Fold this track to mono in both ears.
    pub mono: bool,
    pub fade_in: f32,
    pub fade_out: f32,
    /// Transition dip envelope applied at this span's own edges.
    pub transition_fade_in: f32,
    pub transition_fade_out: f32,
    /// Clip-wide fade envelope over the whole timeline.
    pub global_fade_in: f32,
    pub global_fade_out: f32,
    pub timeline_total: f64,
}

fn edge_fade_gain(local: f64, length: f64, fade_in: f64, fade_out: f64) -> f64 {
    let fade_in_gain = if fade_in > 1e-6 { (local / fade_in).clamp(0.0, 1.0) } else { 1.0 };
    let fade_out_gain =
        if fade_out > 1e-6 { ((length - local) / fade_out).clamp(0.0, 1.0) } else { 1.0 };
    fade_in_gain * fade_out_gain
}

impl TimelineClip {
    /// Multiplies the clip's volume by its fade envelopes at a timeline moment.
    pub fn gain_at(&self, timeline_seconds: f64) -> f32 {
        let local = (timeline_seconds - self.start).clamp(0.0, self.duration());
        let duration = self.duration();
        let volume = if self.volume.is_finite() { self.volume.clamp(0.0, 2.0) } else { 1.0 };
        let track_volume =
            if self.track_volume.is_finite() { self.track_volume.clamp(0.0, 2.0) } else { 1.0 };
        let automation =
            laqtah_contract::audio_keyframe_gain(&self.track_keyframes, timeline_seconds);
        let fade = |value: f32, length: f64| {
            if value.is_finite() { f64::from(value).clamp(0.0, length) } else { 0.0 }
        };
        let clip_gain = edge_fade_gain(
            local,
            duration,
            fade(self.fade_in, duration),
            fade(self.fade_out, duration),
        );
        let transition_gain = edge_fade_gain(
            local,
            duration,
            fade(self.transition_fade_in, duration),
            fade(self.transition_fade_out, duration),
        );
        let total =
            if self.timeline_total.is_finite() { self.timeline_total.max(1e-6) } else { 1e-6 };
        let global_local = timeline_seconds.clamp(0.0, total);
        let global_gain = edge_fade_gain(
            global_local,
            total,
            fade(self.global_fade_in, total),
            fade(self.global_fade_out, total),
        );
        (f64::from(volume)
            * f64::from(track_volume)
            * f64::from(automation)
            * clip_gain
            * transition_gain
            * global_gain) as f32
    }

    fn duration(&self) -> f64 {
        (self.end - self.start).max(0.0)
    }
}

struct TimelineChunk {
    samples: Vec<[f32; 2]>,
    at: usize,
}

/// Pitch-preserving time-stretch grains used for preview speed changes. The export uses
/// FFmpeg `atempo`, so the live mixer overlaps Hann-windowed grains of the source instead of
/// resampling it (which would shift pitch with speed).
const STRETCH_GRAIN: usize = 2048;
const STRETCH_HOP: usize = STRETCH_GRAIN / 2;

struct StretchGrain {
    index: i64,
    base: f64,
    start_frame: f64,
    data: Vec<[f32; 2]>,
}

fn interpolate_source(
    data: &[[f32; 2]],
    start_frame: f64,
    frame: f64,
    low: f64,
    high: f64,
) -> [f32; 2] {
    if data.is_empty() {
        return [0.0; 2];
    }
    let frame = frame.clamp(low, high.max(low));
    let position = (frame - start_frame).clamp(0.0, (data.len() - 1) as f64);
    let index = position.floor() as usize;
    let next = (index + 1).min(data.len() - 1);
    let frac = (position - index as f64) as f32;
    [
        data[index][0] * (1.0 - frac) + data[next][0] * frac,
        data[index][1] * (1.0 - frac) + data[next][1] * frac,
    ]
}

fn mix_time_stretched_clip(
    clip: &TimelineClip,
    reader: &mut Pcm,
    start_frame: u64,
    first_i: usize,
    last_i: usize,
    samples: &mut [[f32; 2]],
    speed: f64,
) -> Result<()> {
    let rate = RATE as f64;
    let clip_start_frame = clip.start * rate;
    let clip_frames = clip.duration() * rate;
    let source_start = clip.source_start * rate;
    let source_end = clip.source_end * rate;
    let low = source_start.min(source_end).max(0.0);
    let high = (source_end.max(source_start) - 1.0).max(low);
    let local_first = start_frame as f64 + first_i as f64 - clip_start_frame;
    let local_last = start_frame as f64 + last_i as f64 - clip_start_frame;
    if local_last <= 0.0 || local_first >= clip_frames || low > reader.frames as f64 {
        return Ok(());
    }
    let g_min = ((local_first - STRETCH_GRAIN as f64).max(0.0) / STRETCH_HOP as f64).floor() as i64;
    let g_max = (local_last / STRETCH_HOP as f64).floor() as i64 + 1;
    let mut grains = Vec::new();
    for index in g_min..=g_max {
        let output_start = index as f64 * STRETCH_HOP as f64;
        if output_start >= clip_frames || output_start + STRETCH_GRAIN as f64 <= 0.0 {
            continue;
        }
        let base = if clip.reverse {
            source_end - output_start * speed
        } else {
            source_start + output_start * speed
        };
        let read_low = if clip.reverse { base - (STRETCH_GRAIN as f64 - 1.0) } else { base };
        let read_high = if clip.reverse { base } else { base + STRETCH_GRAIN as f64 - 1.0 };
        let start_i = read_low.floor().max(low.floor()) as i64;
        let end_i = read_high.ceil().min(high.ceil()) as i64;
        if end_i < start_i || end_i < 0 || start_i as u64 >= reader.frames {
            continue;
        }
        let read_start = start_i.max(0) as u64;
        let read_end = (end_i.max(0) as u64 + 1).min(reader.frames);
        if read_end <= read_start {
            continue;
        }
        let data = reader.read(read_start, (read_end - read_start) as usize)?;
        if data.is_empty() {
            continue;
        }
        grains.push(StretchGrain { index, base, start_frame: read_start as f64, data });
    }
    for (index, target) in samples.iter_mut().enumerate().take(last_i).skip(first_i) {
        let timeline_sec = (start_frame + index as u64) as f64 / rate;
        let local = timeline_sec * rate - clip_start_frame;
        if !(0.0..clip_frames).contains(&local) {
            continue;
        }
        let grain_index = (local / STRETCH_HOP as f64).floor() as i64;
        let mut mixed = [0.0_f32; 2];
        for candidate in [grain_index - 1, grain_index] {
            if candidate < 0 {
                continue;
            }
            let offset = local - candidate as f64 * STRETCH_HOP as f64;
            if !(0.0..STRETCH_GRAIN as f64).contains(&offset) {
                continue;
            }
            let Some(grain) = grains.iter().find(|grain| grain.index == candidate) else {
                continue;
            };
            let window =
                0.5 * (1.0 - (std::f64::consts::TAU * offset / STRETCH_GRAIN as f64).cos());
            if window <= 1e-6 {
                continue;
            }
            let source = if clip.reverse { grain.base - offset } else { grain.base + offset };
            let sample = interpolate_source(&grain.data, grain.start_frame, source, low, high);
            mixed[0] += sample[0] * window as f32;
            mixed[1] += sample[1] * window as f32;
        }
        if clip.mono {
            let folded = (mixed[0] + mixed[1]) * 0.5;
            mixed = [folded, folded];
        }
        let gain = clip.gain_at(timeline_sec);
        target[0] += mixed[0] * gain;
        target[1] += mixed[1] * gain;
    }
    Ok(())
}

struct TimelineState {
    clips: Arc<Vec<TimelineClip>>,
    queue: VecDeque<TimelineChunk>,
    frame: u64,
    produced: u64,
    generation: u64,
    playing: bool,
    volume: f32,
    length: u64,
    error: Option<String>,
}

/// Mixes independent audio clips at their timeline positions while the editor preview plays.
pub struct TimelineAudio {
    state: Arc<Mutex<TimelineState>>,
    stream: cpal::Stream,
    stop: Stop,
}

impl TimelineAudio {
    pub fn new(clips: Vec<TimelineClip>, total: f64) -> Result<Self> {
        let state = Arc::new(Mutex::new(TimelineState {
            clips: Arc::new(clips),
            queue: VecDeque::new(),
            frame: 0,
            produced: 0,
            generation: 0,
            playing: false,
            volume: 1.0,
            length: (total.max(0.0) * RATE as f64).round() as u64,
            error: None,
        }));
        let device =
            cpal::default_host().default_output_device().context("No audio output device")?;
        let config = device
            .supported_output_configs()?
            .find(|c| {
                c.channels() == 2
                    && c.sample_format() == cpal::SampleFormat::F32
                    && c.min_sample_rate() <= RATE
                    && c.max_sample_rate() >= RATE
            })
            .context("Audio output does not support stereo 48 kHz float playback")?
            .with_sample_rate(RATE)
            .config();
        let shared = state.clone();
        let errors = state.clone();
        let stream = device.build_output_stream(
            config,
            move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
                out.fill(0.0);
                let Ok(mut s) = shared.try_lock() else {
                    return;
                };
                if !s.playing {
                    return;
                }
                for pair in out.as_chunks_mut::<2>().0 {
                    let (sample, done) = {
                        let Some(chunk) = s.queue.front_mut() else {
                            break;
                        };
                        let sample = chunk.samples.get(chunk.at).copied().unwrap_or([0.0, 0.0]);
                        chunk.at += 1;
                        (sample, chunk.at >= chunk.samples.len())
                    };
                    if done {
                        s.queue.pop_front();
                    }
                    pair[0] = (sample[0] * s.volume).clamp(-1.0, 1.0);
                    pair[1] = (sample[1] * s.volume).clamp(-1.0, 1.0);
                    s.frame += 1;
                    if s.frame >= s.length {
                        s.playing = false;
                        break;
                    }
                }
            },
            move |error| {
                if let Ok(mut s) = errors.lock() {
                    s.error = Some(error.to_string());
                    s.playing = false;
                }
            },
            None,
        )?;
        let stop = Stop::new();
        let cancel = stop.clone();
        let feed = state.clone();
        std::thread::Builder::new().name("timeline-audio".into()).spawn(move || {
            let mut loaded_paths: Vec<PathBuf> = Vec::new();
            let mut readers: Vec<Pcm> = Vec::new();
            while !cancel.stopped() {
                let work = feed.lock().ok().and_then(|s| {
                    if s.queue.len() < 12 && s.produced < s.length {
                        Some((s.produced, s.generation, s.clips.clone(), s.length))
                    } else {
                        None
                    }
                });
                let Some((start_frame, generation, clips, length)) = work else {
                    std::thread::sleep(Duration::from_millis(4));
                    continue;
                };
                let paths: Vec<PathBuf> = clips.iter().map(|clip| clip.path.clone()).collect();
                if paths != loaded_paths {
                    let mut next = Vec::with_capacity(clips.len());
                    let mut failure = None;
                    for clip in clips.iter() {
                        match Pcm::open(&clip.path) {
                            Ok(pcm) => next.push(pcm),
                            Err(error) => {
                                failure = Some(error);
                                break;
                            }
                        }
                    }
                    if let Some(error) = failure {
                        if let Ok(mut s) = feed.lock() {
                            s.error = Some(format!("{error:#}"));
                            s.playing = false;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                        continue;
                    }
                    readers = next;
                    loaded_paths = paths;
                }
                let mut samples = vec![[0.0_f32; 2]; BLOCK];
                let start_sec = start_frame as f64 / RATE as f64;
                let end_sec = (start_frame + BLOCK as u64) as f64 / RATE as f64;
                let mut failed = None;
                for (clip, reader) in clips.iter().zip(readers.iter_mut()) {
                    if clip.end <= start_sec || clip.start >= end_sec {
                        continue;
                    }
                    let first_i = if clip.start > start_sec {
                        ((clip.start - start_sec) * RATE as f64).ceil().max(0.0) as usize
                    } else {
                        0
                    };
                    let last_i = if clip.end < end_sec {
                        ((clip.end - start_sec) * RATE as f64).ceil().clamp(0.0, BLOCK as f64)
                            as usize
                    } else {
                        BLOCK
                    };
                    if first_i >= last_i.min(BLOCK) {
                        continue;
                    }
                    let speed =
                        if clip.speed.is_finite() && clip.speed > 0.0 { clip.speed } else { 1.0 };
                    let last_i = last_i.min(BLOCK);
                    if (speed - 1.0).abs() > 1e-4 {
                        if let Err(error) = mix_time_stretched_clip(
                            clip,
                            reader,
                            start_frame,
                            first_i,
                            last_i,
                            &mut samples,
                            speed,
                        ) {
                            failed = Some(error);
                            break;
                        }
                        continue;
                    }
                    let mut source_frames = Vec::with_capacity(last_i - first_i);
                    for index in first_i..last_i {
                        let timeline_sec = (start_frame + index as u64) as f64 / RATE as f64;
                        let local = (timeline_sec - clip.start).max(0.0);
                        let source_sec = if clip.reverse {
                            clip.source_end - local * speed
                        } else {
                            clip.source_start + local * speed
                        };
                        source_frames.push((source_sec * RATE as f64).max(0.0));
                    }
                    let low = source_frames.iter().copied().fold(f64::INFINITY, f64::min).max(0.0);
                    let high =
                        source_frames.iter().copied().fold(f64::NEG_INFINITY, f64::max).max(0.0);
                    let min_frame = low.floor() as u64;
                    let max_frame = high.ceil() as u64 + 1;
                    let count = (max_frame.saturating_sub(min_frame) as usize).clamp(1, 8192);
                    let data = match reader.read(min_frame, count) {
                        Ok(data) => data,
                        Err(error) => {
                            failed = Some(error);
                            break;
                        }
                    };
                    if data.is_empty() {
                        continue;
                    }
                    for (offset, frame) in source_frames.into_iter().enumerate() {
                        let rel = (frame - min_frame as f64).max(0.0);
                        let index = (rel.floor() as usize).min(data.len() - 1);
                        let next = data
                            .get((index + 1).min(data.len() - 1))
                            .copied()
                            .unwrap_or(data[index]);
                        let fraction = (rel - index as f64).clamp(0.0, 1.0) as f32;
                        let sample = [
                            data[index][0] * (1.0 - fraction) + next[0] * fraction,
                            data[index][1] * (1.0 - fraction) + next[1] * fraction,
                        ];
                        let sample = if clip.mono {
                            let folded = (sample[0] + sample[1]) * 0.5;
                            [folded, folded]
                        } else {
                            sample
                        };
                        let timeline_sec =
                            (start_frame + (first_i + offset) as u64) as f64 / RATE as f64;
                        let gain = clip.gain_at(timeline_sec);
                        let target = &mut samples[first_i + offset];
                        target[0] += sample[0] * gain;
                        target[1] += sample[1] * gain;
                    }
                }
                if let Some(error) = failed {
                    if let Ok(mut s) = feed.lock() {
                        s.error = Some(format!("{error:#}"));
                        s.playing = false;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                }
                if let Ok(mut s) = feed.lock()
                    && s.generation == generation
                {
                    s.error = None;
                    s.queue.push_back(TimelineChunk { samples, at: 0 });
                    s.produced = (s.produced + BLOCK as u64).min(length);
                }
            }
        })?;
        Ok(Self { state, stream, stop })
    }

    pub fn update(&mut self, clips: Vec<TimelineClip>, total: f64) {
        if let Ok(mut s) = self.state.lock() {
            let length = (total.max(0.0) * RATE as f64).round() as u64;
            let changed = s.clips.as_slice() != clips.as_slice() || s.length != length;
            if changed {
                s.clips = Arc::new(clips);
                s.length = length;
                s.error = None;
                s.generation = s.generation.wrapping_add(1);
                s.queue.clear();
                s.frame = s.frame.min(length);
                s.produced = s.frame.min(length);
            }
        }
    }

    pub fn play_at(&mut self, seconds: f64) -> Result<()> {
        self.seek(seconds);
        self.stream.play()?;
        if let Ok(mut s) = self.state.lock() {
            s.playing = true;
        }
        Ok(())
    }

    pub fn pause(&mut self) {
        if let Ok(mut s) = self.state.lock() {
            s.playing = false;
        }
        let _ = self.stream.pause();
    }

    pub fn seek(&mut self, seconds: f64) {
        if let Ok(mut s) = self.state.lock() {
            let target = (seconds.max(0.0) * RATE as f64).round() as u64;
            let target = target.min(s.length);
            s.generation = s.generation.wrapping_add(1);
            s.frame = target;
            s.produced = target;
            s.queue.clear();
        }
    }

    pub fn set_volume(&mut self, volume: f32) {
        if let Ok(mut s) = self.state.lock() {
            s.volume = volume.clamp(0.0, 1.0);
        }
    }

    pub fn error(&self) -> Option<String> {
        self.state.lock().ok()?.error.clone()
    }
}

impl Drop for TimelineAudio {
    fn drop(&mut self) {
        self.stop.0.store(true, Ordering::Relaxed);
        self.pause();
    }
}

#[cfg(test)]
mod tests {
    use super::TimelineClip;
    use std::path::PathBuf;

    #[test]
    fn timeline_clip_gain_applies_volume_and_fades() {
        let clip = TimelineClip {
            path: PathBuf::from("track.wav"),
            start: 2.0,
            end: 6.0,
            source_start: 0.0,
            source_end: 4.0,
            speed: 1.0,
            reverse: false,
            volume: 0.5,
            track_volume: 1.0,
            track_keyframes: Vec::new(),
            mono: false,
            fade_in: 1.0,
            fade_out: 2.0,
            transition_fade_in: 0.0,
            transition_fade_out: 0.0,
            global_fade_in: 0.0,
            global_fade_out: 0.0,
            timeline_total: 6.0,
        };
        assert!((clip.gain_at(2.0) - 0.0).abs() < 1e-6);
        assert!((clip.gain_at(2.5) - 0.25).abs() < 1e-6);
        assert!((clip.gain_at(4.0) - 0.5).abs() < 1e-6);
        assert!((clip.gain_at(5.0) - 0.25).abs() < 1e-6);
        assert!((clip.gain_at(6.0) - 0.0).abs() < 1e-6);
    }

    #[test]
    fn timeline_clip_track_gain_and_keyframes_multiply_the_clip_volume() {
        let clip = TimelineClip {
            path: PathBuf::from("track.wav"),
            start: 0.0,
            end: 4.0,
            source_start: 0.0,
            source_end: 4.0,
            speed: 1.0,
            reverse: false,
            volume: 0.5,
            track_volume: 1.5,
            track_keyframes: vec![
                laqtah_contract::AudioKeyframe { at: 0.0, volume: 0.5 },
                laqtah_contract::AudioKeyframe { at: 4.0, volume: 1.5 },
            ],
            mono: true,
            fade_in: 0.0,
            fade_out: 0.0,
            transition_fade_in: 0.0,
            transition_fade_out: 0.0,
            global_fade_in: 0.0,
            global_fade_out: 0.0,
            timeline_total: 4.0,
        };
        assert!((clip.gain_at(0.0) - 0.375).abs() < 1e-6);
        assert!((clip.gain_at(2.0) - 0.75).abs() < 1e-6);
        assert!((clip.gain_at(4.0) - 1.125).abs() < 1e-6);
    }
}
