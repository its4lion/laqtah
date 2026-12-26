//! Per-track audio playback for the viewer.
//!
//! The viewer keeps Rune's native player for video, with its own audio output muted, and plays
//! the clip's independent tracks through Laqtah's bounded mixer so each track can be muted
//! independently. The mixer lives in a thread because it owns the output stream and the WAV
//! readers; the view only sends transport and mix commands.

use laqtah_contract::{PreparedClip, TrackEdit};
use laqtah_media::playback::Audio;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, RecvTimeoutError, Sender},
    },
    time::Duration,
};

enum Command {
    Play(f64),
    Pause,
    Seek(f64),
    Mix(Vec<TrackEdit>),
    Volume(f32),
}

struct Shared {
    error: Mutex<Option<String>>,
    ready: AtomicBool,
    /// The mixer's sample-clock position in seconds, as an f64 bit pattern. `u64::MAX` means
    /// the worker has not reported a position yet.
    position: AtomicU64,
}

impl Shared {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            error: Mutex::new(None),
            ready: AtomicBool::new(false),
            position: AtomicU64::new(u64::MAX),
        })
    }

    fn set_error(&self, message: String) {
        *self.error.lock().unwrap_or_else(|error| error.into_inner()) = Some(message);
    }
}

/// The viewer's track mixer, running off the interface thread.
pub struct ViewerAudio {
    shared: Arc<Shared>,
    commands: Option<Sender<Command>>,
}

impl ViewerAudio {
    /// Opens the prepared tracks and queues their initial mix and volume.
    pub fn open(clip: PreparedClip, tracks: Vec<TrackEdit>, volume: f32) -> Self {
        let shared = Shared::new();
        let (sender, receiver) = mpsc::channel();
        let worker_shared = shared.clone();
        let spawned = std::thread::Builder::new().name("viewer-audio".into()).spawn(move || {
            let mut audio = match Audio::new(&clip) {
                Ok(audio) => audio,
                Err(error) => {
                    worker_shared.set_error(format!("{error:#}"));
                    return;
                }
            };
            if !tracks.is_empty() {
                audio.mix(&tracks);
            }
            audio.set_volume(volume.clamp(0.0, 1.0));
            worker_shared.ready.store(true, Ordering::Release);
            loop {
                match receiver.recv_timeout(Duration::from_millis(16)) {
                    Ok(Command::Play(seconds)) => {
                        audio.seek(seconds);
                        if let Err(error) = audio.play() {
                            worker_shared.set_error(format!("{error:#}"));
                            break;
                        }
                    }
                    Ok(Command::Pause) => audio.pause(),
                    Ok(Command::Seek(seconds)) => audio.seek(seconds),
                    Ok(Command::Mix(tracks)) => audio.mix(&tracks),
                    Ok(Command::Volume(volume)) => audio.set_volume(volume.clamp(0.0, 1.0)),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                if let Some(error) = audio.error() {
                    worker_shared.set_error(error);
                    break;
                }
                worker_shared.position.store(audio.position().to_bits(), Ordering::Relaxed);
            }
        });
        if let Err(error) = spawned {
            shared.set_error(format!("Could not start track audio: {error}"));
        }
        Self { shared, commands: Some(sender) }
    }

    /// Whether the output stream opened and no error has stopped the mixer.
    pub fn ready(&self) -> bool {
        self.shared.ready.load(Ordering::Acquire) && self.error().is_none()
    }

    /// The mixer's current playback position, when the worker has reported one.
    pub fn position(&self) -> Option<f64> {
        let bits = self.shared.position.load(Ordering::Relaxed);
        (bits != u64::MAX).then(|| f64::from_bits(bits))
    }

    pub fn error(&self) -> Option<String> {
        self.shared.error.lock().unwrap_or_else(|error| error.into_inner()).clone()
    }

    pub fn play_at(&self, seconds: f64) {
        self.send(Command::Play(seconds));
    }

    pub fn pause(&self) {
        self.send(Command::Pause);
    }

    pub fn seek(&self, seconds: f64) {
        self.send(Command::Seek(seconds));
    }

    pub fn mix(&self, tracks: &[TrackEdit]) {
        self.send(Command::Mix(tracks.to_vec()));
    }

    pub fn set_volume(&self, volume: f32) {
        self.send(Command::Volume(volume));
    }

    fn send(&self, command: Command) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(command);
        }
    }
}

impl Drop for ViewerAudio {
    fn drop(&mut self) {
        // Closing the channel lets the worker drop its output stream off the UI thread.
        self.commands = None;
    }
}
