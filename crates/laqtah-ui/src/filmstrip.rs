//! The viewer filmstrip: decoded once in memory for the open viewer, never cached on disk.

#[cfg(target_os = "linux")]
use laqtah_media::playback::decode_filmstrip_range;
use rune::Pixels;
use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

/// Midpoint samples decoded for the viewer's trim filmstrip.
pub const VIEWER_FILMSTRIP_SAMPLES: usize = 24;

#[cfg(target_os = "linux")]
struct Shared {
    frames: [Pixels; VIEWER_FILMSTRIP_SAMPLES],
    generation: AtomicU64,
}

/// One in-flight or completed filmstrip. Dropping it cancels any decode still running.
pub struct Filmstrip {
    #[cfg(target_os = "linux")]
    shared: Arc<Shared>,
    #[cfg(target_os = "linux")]
    cancel: Arc<AtomicBool>,
    #[cfg(not(target_os = "linux"))]
    batch: Option<rune::Thumbnails>,
    range_start: f64,
    range_end: f64,
}

impl Filmstrip {
    /// Starts the in-memory filmstrip decode in the background.
    ///
    /// Linux uses Laqtah's single batched FFmpeg worker; other desktops use Rune's native
    /// `Thumbnails` queue. Samples are midpoint timestamps and frames stay off disk.
    pub fn start(
        path: PathBuf,
        duration: f64,
        width: u32,
        height: u32,
        fps: u32,
        waker: Option<rune::Waker>,
    ) -> Self {
        Self::start_range(path, 0.0, duration, width, height, fps, waker)
    }

    /// Starts a filmstrip covering `start..end` in source seconds.
    pub fn start_range(
        path: PathBuf,
        start: f64,
        end: f64,
        width: u32,
        height: u32,
        fps: u32,
        waker: Option<rune::Waker>,
    ) -> Self {
        let start = if start.is_finite() { start.max(0.0) } else { 0.0 };
        let end = if end.is_finite() { end.max(start) } else { start };
        #[cfg(target_os = "linux")]
        {
            let shared = Arc::new(Shared {
                frames: std::array::from_fn(|_| Pixels::new()),
                generation: AtomicU64::new(0),
            });
            let cancel = Arc::new(AtomicBool::new(false));
            if !path.is_file() || end - start <= 0.0 {
                return Self { shared, cancel, range_start: start, range_end: end };
            }
            let stop = cancel.clone();
            let worker = shared.clone();
            let spawned =
                std::thread::Builder::new().name("clip-filmstrip".into()).spawn(move || {
                    let result = decode_filmstrip_range(
                        &path,
                        start,
                        end,
                        VIEWER_FILMSTRIP_SAMPLES,
                        width,
                        height,
                        fps,
                        &stop,
                        |index, frame| {
                            worker.frames[index].set(frame.width, frame.height, frame.rgba);
                            worker.generation.fetch_add(1, Ordering::Relaxed);
                            if let Some(waker) = &waker {
                                waker.as_ref()();
                            }
                        },
                    );
                    if result.is_err() {
                        worker.generation.fetch_add(1, Ordering::Relaxed);
                    }
                });
            if spawned.is_err() {
                shared.generation.fetch_add(1, Ordering::Relaxed);
            }
            Self { shared, cancel, range_start: start, range_end: end }
        }
        #[cfg(not(target_os = "linux"))]
        {
            if !path.is_file() || end - start <= 0.0 {
                return Self { batch: None, range_start: start, range_end: end };
            }
            let count = VIEWER_FILMSTRIP_SAMPLES;
            let span = end - start;
            let times = (0..count).map(|index| start + (index as f64 + 0.5) * span / count as f64);
            let (target_w, target_h) = laqtah_media::playback::filmstrip_target_size(width, height);
            let mut request = rune::Thumbnails::request(path)
                .times(times)
                .max_size(target_w.max(target_h))
                .precision(rune::ThumbnailPrecision::NearestKeyframe);
            if let Some(waker) = waker {
                request = request.waker(waker);
            }
            Self { batch: Some(request.start()), range_start: start, range_end: end }
        }
    }

    /// The source range this filmstrip covers.
    pub fn range(&self) -> (f64, f64) {
        (self.range_start, self.range_end)
    }

    /// Maps a source timestamp to the nearest decoded sample.
    pub fn sample_at(&self, source_seconds: f64) -> usize {
        let span = (self.range_end - self.range_start).max(1e-6);
        let fraction = ((source_seconds - self.range_start) / span).clamp(0.0, 0.999_999);
        (fraction * VIEWER_FILMSTRIP_SAMPLES as f64).floor() as usize
    }

    /// A decoded frame, once its sample has landed.
    pub fn frame(&self, index: usize) -> Option<&Pixels> {
        #[cfg(target_os = "linux")]
        {
            self.shared.frames.get(index).filter(|pixels| pixels.size().0 > 0)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let frame = self.batch.as_ref()?.frame(index)?;
            frame.is_ready().then(|| frame.pixels())
        }
    }

    /// Changes as samples land so the view repaints; Linux bumps once per batch.
    pub fn generation(&self) -> u64 {
        #[cfg(target_os = "linux")]
        {
            self.shared.generation.load(Ordering::Relaxed)
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.batch
                .as_ref()
                .map_or(0, |batch| ((batch.completed() as u64) << 1) | u64::from(batch.is_done()))
        }
    }
}

impl Drop for Filmstrip {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        {
            self.cancel.store(true, Ordering::Relaxed);
        }
        #[cfg(not(target_os = "linux"))]
        {
            if let Some(batch) = &self.batch {
                batch.cancel();
            }
        }
    }
}
