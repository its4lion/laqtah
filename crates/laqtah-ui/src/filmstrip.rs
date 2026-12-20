//! The viewer filmstrip: decoded once in memory for the open viewer, never cached on disk.

#[cfg(target_os = "linux")]
use laqtah_media::playback::decode_filmstrip;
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
        #[cfg(target_os = "linux")]
        {
            let shared = Arc::new(Shared {
                frames: std::array::from_fn(|_| Pixels::new()),
                generation: AtomicU64::new(0),
            });
            let cancel = Arc::new(AtomicBool::new(false));
            if !path.is_file() || !duration.is_finite() || duration <= 0.0 {
                return Self { shared, cancel };
            }
            let stop = cancel.clone();
            let worker = shared.clone();
            let spawned =
                std::thread::Builder::new().name("clip-filmstrip".into()).spawn(move || {
                    let result = decode_filmstrip(
                        &path,
                        duration,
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
            Self { shared, cancel }
        }
        #[cfg(not(target_os = "linux"))]
        {
            if !path.is_file() || !duration.is_finite() || duration <= 0.0 {
                return Self { batch: None };
            }
            let count = VIEWER_FILMSTRIP_SAMPLES;
            let times = (0..count).map(|index| (index as f64 + 0.5) * duration / count as f64);
            let (target_w, target_h) = laqtah_media::playback::filmstrip_target_size(width, height);
            let mut request = rune::Thumbnails::request(path)
                .times(times)
                .max_size(target_w.max(target_h))
                .precision(rune::ThumbnailPrecision::NearestKeyframe);
            if let Some(waker) = waker {
                request = request.waker(waker);
            }
            Self { batch: Some(request.start()) }
        }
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
