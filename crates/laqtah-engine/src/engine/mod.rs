//! The recording engine, one implementation per platform.
//!
//! The contract of this module: `start`, `save`, `stop` and the health checks are the full
//! extent of what the engine thread uses. Everything above the process — probing the file the
//! engine wrote, filing it in the library, validating the stream layout — is platform-independent
//! and belongs to the controller: on the engine thread for a synchronous save, or on the
//! detached save worker when the platform can hand the flush off.

use anyhow::Result;
use laqtah_contract::{CaptureMode, CaptureSettings};
use std::path::PathBuf;

#[cfg(not(windows))]
mod gsr;
// The encoded-fragment ring is only used by the Windows WGC adapter in production. It is
// platform-independent and compiled under `test` so its disk/index/parser unit tests run on
// Linux as well.
#[cfg(any(windows, test))]
mod replay;
#[cfg(any(windows, test))]
mod replay_disk;
#[cfg(windows)]
mod wgc;

/// The engine that owns a running capture and either its replay buffer or its session file.
///
/// The controller drives one engine at a time through these calls only.
pub trait Recorder {
    /// Starts a capture with the user's settings. The selection of sources is verified here:
    /// a start without the audio the user asked for is refused. The engine writes what it
    /// saves into `inbox`, which the library files after a validation.
    fn start(&mut self, settings: &CaptureSettings, inbox: &std::path::Path) -> Result<()>;

    /// The recorded sources, as id and label pairs in track order.
    fn sources(&self) -> &[(String, String)];

    /// Whether this recorder is filling a replay buffer or writing one session file.
    fn mode(&self) -> CaptureMode {
        CaptureMode::Replay
    }

    /// The file a full session is writing, when this is a session recorder.
    ///
    /// The controller keeps this path for a crash message and never adopts a partial file.
    fn recording_path(&self) -> Option<PathBuf> {
        None
    }

    /// Whether the first audio stream is a derived mix rather than an independent source.
    fn has_compatibility_mix(&self) -> bool {
        false
    }

    /// Changes one source's capture level while a session is running.
    ///
    /// Linux applies levels through PipeWire/PulseAudio outside the recorder, so the default is a
    /// no-op there. The Windows engine owns its gain stage and applies the change live.
    fn set_audio_volume(&mut self, _id: &str, _percent: u8) {}

    /// Whether per-source levels are baked into the saved audio by the capture path.
    ///
    /// Windows scales the samples it writes. GSR has no such stage, so the controller applies
    /// application levels to the saved file instead of changing the app's playback level.
    fn captures_audio_gain(&self) -> bool {
        false
    }

    /// Flushes the replay buffer into one file.
    fn save(&mut self, seconds: Option<u64>) -> Result<SaveOutcome>;

    /// Takes a save off this recorder so it can run on a worker thread.
    ///
    /// The engine thread only calls this while the session is alive; the returned job must not
    /// borrow the recorder. `None` keeps the engine on its synchronous `save` path, which is
    /// what the Windows WGC adapter uses until its replay ring exposes a detached save.
    fn detach_save(&mut self) -> Result<Option<Box<dyn DetachedSave>>> {
        Ok(None)
    }

    /// Stops the capture. Unsaved replay history is lost.
    ///
    /// A full session returns the finalized file it wrote, so the controller can validate and
    /// adopt it exactly like a saved replay. Replay mode returns `None`.
    fn stop(&mut self) -> Result<Option<SaveOutcome>>;

    /// Whether the engine is alive and capturing.
    fn is_running(&mut self) -> bool;

    /// Names the source the capture lost, when it lost one. `None` while healthy.
    fn lost_source(&mut self) -> Option<String>;
}

/// A save that runs without borrowing the recorder.
///
/// The GSR adapter only keeps the private socket path here, so the engine loop can answer
/// status, volume and stop requests while the engine writes the replay. The Windows adapter
/// can implement this later without changing the controller's save state machine.
pub trait DetachedSave: Send {
    /// Flushes the replay buffer into one file and waits for the engine's confirmation.
    fn save(self: Box<Self>, seconds: Option<u64>) -> Result<SaveOutcome>;
}

/// The file the engine flushed the buffer into.
#[derive(Debug)]
pub struct SaveOutcome {
    pub path: PathBuf,
    /// Time between the request and the confirmation of the engine.
    pub reply_latency: std::time::Duration,
}

/// Builds the recorder for this platform. The selection is a compile-time decision.
pub fn strategy() -> Box<dyn Recorder + Send> {
    #[cfg(windows)]
    {
        Box::new(wgc::WgcRecorder::default())
    }
    #[cfg(not(windows))]
    {
        Box::new(gsr::GsrRecorder::default())
    }
}
