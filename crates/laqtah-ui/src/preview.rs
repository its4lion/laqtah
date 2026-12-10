//! The editor's native preview: a decode thread that keeps the frame at the playhead in a
//! shared `rune::Pixels`, which the view draws like any other picture.
//!
//! The player lives in this thread because it owns the decoders and the audio sink. The view
//! only reads the picture, the position and the transport state, so the editor never blocks
//! the interface while a clip is decoded.

use laqtah_contract::{ClipSummary, EditModel, PreparedClip};
use laqtah_media::playback::{Picture, Player, decode_timeline_frame};
use laqtah_media::{editor, edits};
use rune::Pixels;
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    time::Duration,
};

pub const TIMELINE_FRAMES: usize = 8;

/// What the view asks the preview thread to do.
pub enum Command {
    Play,
    Pause,
    Seek(f64),
    SetEdits(EditModel),
    Volume(f32),
}

/// The state the view reads while the preview thread works.
struct Shared {
    pixels: Pixels,
    timeline: [Pixels; TIMELINE_FRAMES],
    position: Mutex<f64>,
    playing: Mutex<bool>,
    error: Mutex<Option<String>>,
    /// Bumped when the picture, transport or error changes.
    generation: Mutex<u64>,
}

impl Shared {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            pixels: Pixels::new(),
            timeline: std::array::from_fn(|_| Pixels::new()),
            position: Mutex::new(0.0),
            playing: Mutex::new(false),
            error: Mutex::new(None),
            generation: Mutex::new(0),
        })
    }
}

/// The preview of one clip: its frames, decoded in the background.
pub struct Preview {
    shared: Arc<Shared>,
    commands: Option<Sender<Command>>,
    cancel: Arc<AtomicBool>,
}

impl Preview {
    /// Opens the editor's prepared tracks and saved edits.
    pub fn open(clip: PreparedClip, edits: EditModel) -> Self {
        Self::spawn(edits.trim_start, move |_| Ok((clip, edits)))
    }

    /// Reads a saved clip for playback while the viewer shows its library metadata.
    pub fn open_viewer(clip: ClipSummary) -> Self {
        let path = Path::new(&clip.path).to_owned();
        let duration = clip.duration_seconds;
        let preview = Self::spawn(0.0, move |cancel| {
            let prepared = editor::prepare_playback(Path::new(&clip.path), &clip.clip_id, cancel)?;
            let edits = edits::load(&prepared);
            Ok((prepared, edits))
        });
        preview.spawn_timeline(path, duration);
        preview
    }

    /// Opens a clip the controller already prepared, with the viewer's filmstrip.
    pub fn open_with_timeline(clip: PreparedClip, edits: EditModel) -> Self {
        let path = Path::new(&clip.path).to_owned();
        let duration = clip.duration_seconds;
        let preview = Self::open(clip, edits);
        preview.spawn_timeline(path, duration);
        preview
    }

    fn spawn_timeline(&self, path: PathBuf, duration: f64) {
        if !duration.is_finite() || duration <= 0.0 {
            return;
        }
        let (shared, cancel) = (self.shared.clone(), self.cancel.clone());
        let _ = std::thread::Builder::new().name("clip-timeline".into()).spawn(move || {
            for (index, pixels) in shared.timeline.iter().enumerate() {
                let seconds = duration * index as f64 / TIMELINE_FRAMES as f64;
                let Ok(frame) = decode_timeline_frame(&path, seconds, &cancel) else {
                    break;
                };
                pixels.set(frame.width, frame.height, frame.rgba);
                *shared.generation.lock().unwrap_or_else(|error| error.into_inner()) += 1;
            }
        });
    }

    fn spawn(
        position: f64,
        prepare: impl FnOnce(&AtomicBool) -> anyhow::Result<(PreparedClip, EditModel)> + Send + 'static,
    ) -> Self {
        let shared = Shared::new();
        let (sender, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        *shared.position.lock().unwrap_or_else(|error| error.into_inner()) = position;
        let worker_shared = shared.clone();
        let worker = std::thread::Builder::new().name("clip-preview".into()).spawn(move || {
            match prepare(&stop) {
                Ok((clip, edits)) if !stop.load(Ordering::Relaxed) => {
                    worker_loop(worker_shared, receiver, clip, edits, &stop);
                }
                Ok(_) => {}
                Err(error) => report_error(&worker_shared, format!("{error:#}")),
            }
        });
        if let Err(error) = worker {
            report_error(&shared, format!("Could not start playback: {error}"));
        }
        Self { shared, commands: Some(sender), cancel }
    }

    /// The picture at the playhead.
    pub fn pixels(&self) -> &Pixels {
        &self.shared.pixels
    }

    pub fn timeline_frame(&self, index: usize) -> Option<&Pixels> {
        self.shared.timeline.get(index).filter(|pixels| pixels.size().0 > 0)
    }

    /// Where the playhead is, in seconds.
    pub fn position(&self) -> f64 {
        *self.shared.position.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Whether the clip is playing.
    pub fn playing(&self) -> bool {
        *self.shared.playing.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// What the decoder or the audio sink complained about.
    pub fn error(&self) -> Option<String> {
        self.shared.error.lock().unwrap_or_else(|error| error.into_inner()).clone()
    }

    /// Counts the frames that landed, so the view can tell a new frame from the last one.
    pub fn generation(&self) -> u64 {
        *self.shared.generation.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub fn play(&self) {
        self.send(Command::Play);
    }

    pub fn pause(&self) {
        self.send(Command::Pause);
    }

    /// Moves the playhead, in seconds.
    pub fn seek(&self, seconds: f64) {
        self.send(Command::Seek(seconds));
    }

    pub fn set_edits(&self, edits: EditModel) {
        self.send(Command::SetEdits(edits));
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

impl Drop for Preview {
    fn drop(&mut self) {
        // Let the worker release its decoders off the UI thread.
        self.cancel.store(true, Ordering::Relaxed);
        self.commands = None;
    }
}

fn report_error(shared: &Shared, message: String) {
    *shared.error.lock().unwrap_or_else(|error| error.into_inner()) = Some(message);
    *shared.generation.lock().unwrap_or_else(|error| error.into_inner()) += 1;
}

/// The decode thread: it owns the player and publishes what the view shows.
fn worker_loop(
    shared: Arc<Shared>,
    commands: Receiver<Command>,
    clip: PreparedClip,
    mut edits: EditModel,
    cancel: &AtomicBool,
) {
    let mut player = match Player::open(clip) {
        Ok(player) => player,
        Err(error) => {
            report_error(&shared, format!("{error:#}"));
            return;
        }
    };
    if edits.trim_start > 0.0
        && let Err(error) = player.seek(edits.trim_start)
    {
        player.error = Some(format!("{error:#}"));
    }
    let mut published = None;
    while !cancel.load(Ordering::Relaxed) {
        let result = match commands.recv_timeout(Duration::from_millis(16)) {
            Ok(Command::Play) => {
                let position = player.position();
                if position < edits.trim_start || position >= edits.trim_end {
                    player.seek(edits.trim_start).and_then(|()| player.play(&edits.tracks))
                } else {
                    player.play(&edits.tracks)
                }
            }
            Ok(Command::Pause) => {
                player.pause();
                Ok(())
            }
            Ok(Command::Seek(seconds)) => {
                player.seek(seconds.clamp(edits.trim_start, edits.trim_end))
            }
            Ok(Command::Volume(volume)) => {
                player.set_volume(volume);
                Ok(())
            }
            Ok(Command::SetEdits(next)) => {
                edits = next;
                player.mix(&edits.tracks);
                let position = player.position();
                if position < edits.trim_start || position > edits.trim_end {
                    player.pause();
                    player.seek(position.clamp(edits.trim_start, edits.trim_end))
                } else {
                    Ok(())
                }
            }
            Err(RecvTimeoutError::Timeout) => Ok(()),
            Err(RecvTimeoutError::Disconnected) => break,
        };
        if let Err(error) = result {
            player.error = Some(format!("{error:#}"));
        }

        let was_playing = player.playing();
        player.tick();
        if was_playing && player.position() >= edits.trim_end {
            player.pause();
            if player.position() > edits.trim_end
                && let Err(error) = player.seek(edits.trim_end)
            {
                player.error = Some(format!("{error:#}"));
            }
        }
        let position = player.position();
        let playing = player.playing();
        let mut last_position = shared.position.lock().unwrap_or_else(|error| error.into_inner());
        let mut last_playing = shared.playing.lock().unwrap_or_else(|error| error.into_inner());
        let mut last_error = shared.error.lock().unwrap_or_else(|error| error.into_inner());
        let mut changed =
            *last_position != position || *last_playing != playing || *last_error != player.error;
        *last_position = position;
        *last_playing = playing;
        if *last_error != player.error {
            last_error.clone_from(&player.error);
        }
        drop((last_position, last_playing, last_error));

        if let Some(picture) = &player.picture
            && !published.as_ref().is_some_and(|previous| Arc::ptr_eq(previous, picture))
        {
            publish(&shared, picture);
            published = Some(picture.clone());
            changed = true;
        }
        if changed {
            *shared.generation.lock().unwrap_or_else(|error| error.into_inner()) += 1;
        }
    }
}

/// Publishes the decoder's RGBA frame without changing channel order.
fn publish(shared: &Shared, picture: &Picture) {
    shared.pixels.set(picture.width, picture.height, picture.rgba.clone());
}
