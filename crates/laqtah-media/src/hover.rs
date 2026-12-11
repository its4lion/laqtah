//! Tiny muted hover previews for the library.
//!
//! Hovering a card decodes a handful of small frames from the saved file. The decode is
//! deliberately separate from [`crate::playback`]: it never opens an audio sink, never extracts
//! a waveform and never prepares editor tracks. `ffmpeg` is asked for one still per sample
//! point, at a thumbnail-sized resolution, on a worker thread. The UI only reads the finished
//! frames, so hovering a card cannot block a frame.
//!
//! Frames are cached per clip id by [`HoverCache`], with a small bound. A failed decode is a
//! quiet empty result: the caller keeps drawing the card's ordinary still.

use crate::playback::{Picture, decode_timeline_frame};
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

/// Where inside the clip the preview samples land. Three points are enough to hint at motion
/// while remaining a bounded burst of `ffmpeg` work.
pub const HOVER_SAMPLE_POINTS: [f64; 3] = [0.2, 0.5, 0.8];

/// The maximum number of clips whose frames stay in memory. Three 192 × 108 RGBA frames are
/// about 250 KB, so this caps the cache at roughly 6 MB.
pub const HOVER_CACHE_CAPACITY: usize = 24;

struct Shared {
    frames: Mutex<Vec<Picture>>,
    error: Mutex<Option<String>>,
    generation: AtomicU64,
    cancel: Arc<AtomicBool>,
}

/// The frames of one clip, decoded in the background.
///
/// The frames arrive as they are decoded. Dropping every handle cancels a decode that is still
/// running; a finished decode is hashed only by the frames it produced.
pub struct HoverFrames {
    shared: Arc<Shared>,
}

impl HoverFrames {
    /// Starts decoding up to [`HOVER_SAMPLE_POINTS`] stills from `path`.
    ///
    /// `duration_seconds` comes from the library summary so the worker does not need an extra
    /// probe. A missing file or a zero duration is a quiet failure; [`Self::error`] says why.
    pub fn start(path: impl Into<PathBuf>, duration_seconds: f64) -> Self {
        let path = path.into();
        let shared = Arc::new(Shared {
            frames: Mutex::new(Vec::new()),
            error: Mutex::new(None),
            generation: AtomicU64::new(0),
            cancel: Arc::new(AtomicBool::new(false)),
        });
        if !path.is_file() {
            set_error(&shared, "Preview file is missing");
            return Self { shared };
        }
        if !duration_seconds.is_finite() || duration_seconds <= 0.0 {
            set_error(&shared, "Preview duration is unknown");
            return Self { shared };
        }
        let worker = shared.clone();
        let result = std::thread::Builder::new()
            .name("laqtah-hover-preview".into())
            .spawn(move || decode_loop(&worker, &path, duration_seconds));
        if let Err(error) = result {
            set_error(&shared, format!("Could not start the preview decoder: {error}"));
        }
        Self { shared }
    }

    /// How many sample frames have landed so far.
    pub fn len(&self) -> usize {
        lock(&self.shared.frames).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// One decoded frame, copied out of the shared buffer.
    pub fn frame(&self, index: usize) -> Option<Picture> {
        lock(&self.shared.frames).get(index).cloned()
    }

    /// Bumped whenever another frame lands.
    pub fn generation(&self) -> u64 {
        self.shared.generation.load(Ordering::Relaxed)
    }

    /// The last decoder failure, if the clip could not be sampled.
    pub fn error(&self) -> Option<String> {
        lock(&self.shared.error).clone()
    }

    /// Stops a decode that is still running. Finished frames stay readable.
    pub fn cancel(&self) {
        self.shared.cancel.store(true, Ordering::Relaxed);
    }
}

impl Drop for HoverFrames {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn decode_loop(shared: &Shared, path: &Path, duration_seconds: f64) {
    for point in HOVER_SAMPLE_POINTS {
        if shared.cancel.load(Ordering::Relaxed) {
            return;
        }
        let seconds = (duration_seconds * point).clamp(0.0, duration_seconds);
        match decode_timeline_frame(path, seconds, &shared.cancel) {
            Ok(frame) => {
                lock(&shared.frames).push(frame);
                shared.generation.fetch_add(1, Ordering::Relaxed);
            }
            Err(error) => {
                set_error(shared, format!("{error:#}"));
                return;
            }
        }
    }
}

fn set_error(shared: &Shared, message: impl Into<String>) {
    *lock(&shared.error) = Some(message.into());
    shared.generation.fetch_add(1, Ordering::Relaxed);
}

/// A per-clip-id cache of [`HoverFrames`].
///
/// The UI owns one of these for the whole session. Asking twice for the same clip reuses the
/// same background decode, so moving the pointer back over a card is free. The least recently
/// started entry is dropped when the bound is reached.
#[derive(Default)]
pub struct HoverCache {
    entries: HashMap<String, Arc<HoverFrames>>,
    order: VecDeque<String>,
}

impl HoverCache {
    /// Returns the frames for `clip_id`, starting a decode on first use.
    pub fn get_or_start(
        &mut self,
        clip_id: &str,
        path: impl AsRef<Path>,
        duration_seconds: f64,
    ) -> Arc<HoverFrames> {
        if let Some(frames) = self.entries.get(clip_id) {
            return frames.clone();
        }
        let frames = Arc::new(HoverFrames::start(path.as_ref(), duration_seconds));
        if self.entries.len() >= HOVER_CACHE_CAPACITY
            && let Some(oldest) = self.order.pop_front()
        {
            self.entries.remove(&oldest);
        }
        self.order.push_back(clip_id.to_owned());
        self.entries.insert(clip_id.to_owned(), frames.clone());
        frames
    }

    /// Stops every decode and forgets the frames. Used when a recording starts, so a hover
    /// preview can never compete with capture, and when the library root changes.
    pub fn clear(&mut self) {
        for frames in self.entries.values() {
            frames.cancel();
        }
        self.entries.clear();
        self.order.clear();
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl Drop for HoverCache {
    fn drop(&mut self) {
        self.clear();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_video_yields_three_small_muted_frames() {
        let path = std::env::temp_dir()
            .join(format!("laqtah-hover-{}.mp4", crate::library::new_clip_id()));
        let generated = std::process::Command::new(crate::tools::ffmpeg())
            .args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=30"])
            .args(["-t", "2", "-c:v", "mpeg4", "-an"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(generated.status.success(), "{}", String::from_utf8_lossy(&generated.stderr));

        let frames = HoverFrames::start(&path, 2.0);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while frames.len() < HOVER_SAMPLE_POINTS.len() {
            assert!(
                std::time::Instant::now() < deadline,
                "hover frames did not decode: {:?}",
                frames.error()
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(frames.len(), HOVER_SAMPLE_POINTS.len());
        let frame = frames.frame(1).expect("middle frame");
        assert_eq!((frame.width, frame.height), (192, 108));
        assert_eq!(frame.rgba.len(), 192 * 108 * 4);
        drop(frames);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_missing_file_fails_quietly_and_the_cache_is_bounded() {
        let frames = HoverFrames::start("/nonexistent/laqtah-hover.mp4", 10.0);
        assert!(frames.is_empty());
        assert!(frames.error().is_some());

        let mut cache = HoverCache::default();
        let missing = "/nonexistent/laqtah-hover.mp4";
        let first = cache.get_or_start("same-clip", missing, 10.0);
        let second = cache.get_or_start("same-clip", missing, 10.0);
        assert!(Arc::ptr_eq(&first, &second), "a repeated hover reuses the decode");
        assert_eq!(cache.len(), 1);
        for index in 0..HOVER_CACHE_CAPACITY + 3 {
            cache.get_or_start(&format!("clip-{index}"), missing, 10.0);
        }
        assert_eq!(cache.len(), HOVER_CACHE_CAPACITY);
        cache.clear();
        assert!(cache.is_empty());
    }
}
