use super::*;
use crate::pcm::{Pcm, RATE};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::{collections::VecDeque, time::Duration};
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
                            pair[0] += frame[0] * s.gains[i];
                            pair[1] += frame[1] * s.gains[i];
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
                s.gains[i] = edits
                    .iter()
                    .find(|t| t.stream_index == *index)
                    .map(|t| if t.muted { 0.0 } else { 10f32.powf(t.gain_db as f32 / 20.0) })
                    .unwrap_or(0.0);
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
