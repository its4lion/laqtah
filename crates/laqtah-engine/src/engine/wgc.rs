//! The Windows port: Windows.Graphics.Capture + WASAPI + bundled FFmpeg.
//!
//! Status: implemented as source code, never built or run on Windows from this Linux checkout.
//! The product does not claim Windows support until the gate in `docs/windows.md` is met.
//!
//! The engine is a worker thread because every WinRT, Direct3D and WASAPI object is
//! apartment-bound and none of those COM interfaces is `Send`. `WgcRecorder` stays on the
//! controller's engine thread and owns only channels and label/state data:
//!
//! - `capture` creates the D3D11 device, `GraphicsCaptureItem`, frame pool and session, then
//!   paces BGRA frames into FFmpeg stdin.
//! - `audio` opens WASAPI loopback/microphone capture, applies the per-source percentage from
//!   `CaptureSettings::audio_volume`, fills silence and writes PCM s16le into named pipes.
//! - `encoder` owns the bundled `ffmpeg.exe` process, its job object and stderr tail.
//! - `engine::replay` parses the fragmented MP4 stdout into an encoded-fragment ring (RAM or a
//!   file-backed disk ring) and performs the save/remux/probe/atomic-rename path.
//! - `picker` resolves the persisted `CaptureTargetKind::Window`/`Monitor` id without ever
//!   substituting a different target.
//! - `worker` sequences startup, commands, loss and shutdown.
//!
//! The full design and validation checklist are in `docs/windows.md`.
#![cfg(windows)]
#![allow(dead_code)]

mod audio;
mod capture;
mod encoder;
mod picker;
mod worker;

use super::{Recorder, SaveOutcome};
use anyhow::{Context, Result, anyhow};
use laqtah_contract::{AudioVolume, CaptureMode, CaptureSettings, SESSION_SAVE_MESSAGE};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Bound for the replay worker's save reply. Kept below the controller's 300 s command wait so
/// the specific save timeout, not a generic busy error, reaches the user.
const SAVE_TIMEOUT: Duration = Duration::from_secs(240);

/// The Windows implementation of the platform `Recorder` contract.
#[derive(Default)]
pub(crate) struct WgcRecorder {
    worker: Option<Worker>,
    sources: Vec<(String, String)>,
    mix_first: bool,
    mode: CaptureMode,
    /// The intermediate full-session file. Kept for the controller's crash message; only a
    /// finalized, probed file is returned from `stop`.
    session_path: Option<std::path::PathBuf>,
}

impl Recorder for WgcRecorder {
    fn start(&mut self, settings: &CaptureSettings, inbox: &Path) -> Result<()> {
        validate_settings(settings)?;
        anyhow::ensure!(self.worker.is_none(), "Stop recording before applying changes");

        std::fs::create_dir_all(inbox).context("Could not create the capture inbox")?;

        let (commands_tx, commands_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(4);
        let shared = Arc::new(Shared::default());
        let mode = settings.mode;
        let settings = settings.clone();
        let inbox = inbox.to_path_buf();
        let worker_shared = shared.clone();
        let panic_shared = shared.clone();
        let thread = std::thread::Builder::new()
            .name("laqtah-wgc-worker".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    worker::run(settings, inbox, commands_rx, ready_tx, worker_shared);
                }));
                if result.is_err() {
                    panic_shared.fail("The Windows capture worker stopped unexpectedly");
                }
            })
            .context("Could not start the Windows capture worker")?;

        match ready_rx.recv_timeout(Duration::from_secs(90)) {
            Ok(Ok(info)) => {
                self.sources = info.sources;
                self.mix_first = info.mix_first;
                self.mode = mode;
                self.session_path = info.session_path;
                self.worker = Some(Worker { commands: commands_tx, shared, thread: Some(thread) });
                Ok(())
            }
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(anyhow!(error))
            }
            Err(error) => {
                shared.request_stop();
                let _ = thread.join();
                Err(anyhow!("The Windows capture did not start: {error}"))
            }
        }
    }

    fn sources(&self) -> &[(String, String)] {
        &self.sources
    }

    fn mode(&self) -> CaptureMode {
        self.mode
    }

    fn recording_path(&self) -> Option<std::path::PathBuf> {
        self.session_path.clone()
    }

    fn has_compatibility_mix(&self) -> bool {
        self.mix_first
    }

    fn save(&mut self, seconds: Option<u64>) -> Result<SaveOutcome> {
        anyhow::ensure!(!self.mode.is_session(), "{SESSION_SAVE_MESSAGE}");
        let worker = self.worker.as_ref().context("Start recording before saving a replay")?;
        anyhow::ensure!(
            !worker.shared.stop_requested(),
            "The capture is no longer running; start it again before saving"
        );
        let started = std::time::Instant::now();
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        worker
            .commands
            .send(Command::Save { seconds, reply: reply_tx })
            .context("The Windows capture worker is no longer running")?;
        let result = reply_rx
            .recv_timeout(SAVE_TIMEOUT)
            .context("The Windows replay save timed out before the engine confirmed it")?;
        result.map(|path| SaveOutcome { path, reply_latency: started.elapsed() })
    }

    fn stop(&mut self) -> Result<Option<SaveOutcome>> {
        let started = std::time::Instant::now();
        let result = match self.worker.take() {
            Some(worker) => worker.stop(),
            None => Ok(None),
        };
        self.sources.clear();
        self.mix_first = false;
        self.mode = CaptureMode::Replay;
        self.session_path = None;
        result.map(|path| {
            path.map(|path| SaveOutcome { path, reply_latency: started.elapsed() })
        })
    }

    fn is_running(&mut self) -> bool {
        self.worker.as_ref().is_some_and(|worker| worker.shared.is_running())
    }

    fn lost_source(&mut self) -> Option<String> {
        self.worker.as_ref().and_then(|worker| worker.shared.lost_source())
    }

    fn set_audio_volume(&mut self, id: &str, percent: u8) {
        if let Some(worker) = self.worker.as_ref() {
            let _ = worker.commands.send(Command::SetVolume { id: id.to_string(), percent });
        }
    }

    fn captures_audio_gain(&self) -> bool {
        true
    }
}

impl Drop for WgcRecorder {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = worker.stop();
        }
    }
}

/// The controller-side handle to the capture worker.
struct Worker {
    commands: Sender<Command>,
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Worker {
    fn stop(mut self) -> Result<Option<std::path::PathBuf>> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let sent = self.commands.send(Command::Stop { reply: reply_tx }).is_ok();
        // A full session stop closes FFmpeg's inputs, waits for it to finalize, remuxes and
        // probes the file. Keep this below the controller's 300 s command wait.
        let reply = if sent { reply_rx.recv_timeout(SAVE_TIMEOUT).ok() } else { None };
        if let Some(thread) = self.thread.take() {
            let joined = thread.join();
            if joined.is_err() {
                return Err(anyhow!("The Windows capture worker panicked during shutdown"));
            }
        }
        match reply {
            Some(Ok(path)) => Ok(path),
            Some(Err(error)) => Err(anyhow!(error)),
            None => Ok(None),
        }
    }
}

/// Commands accepted by the capture worker.
pub(super) enum Command {
    Save { seconds: Option<u64>, reply: SyncSender<Result<std::path::PathBuf>> },
    Stop { reply: SyncSender<Result<Option<std::path::PathBuf>>> },
    SetVolume { id: String, percent: u8 },
}

/// State shared between the worker, capture/audio threads and the controller-facing handle.
#[derive(Default)]
pub(super) struct Shared {
    running: AtomicBool,
    stop: AtomicBool,
    lost: Mutex<Option<String>>,
    /// Per-source gain in percent, readable by each WASAPI reader on every packet.
    gains: Mutex<HashMap<String, u8>>,
}

impl Shared {
    pub(super) fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    pub(super) fn stop_requested(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    pub(super) fn request_stop(&self) {
        self.stop.store(true, Ordering::Release);
        self.running.store(false, Ordering::Release);
    }

    pub(super) fn mark_running(&self) -> bool {
        if self.stop.load(Ordering::Acquire) {
            return false;
        }
        self.running.store(true, Ordering::Release);
        true
    }

    /// Records the first lost source and stops the whole session. A replacement is never chosen.
    pub(super) fn fail(&self, label: impl Into<String>) {
        if let Ok(mut lost) = self.lost.lock()
            && lost.is_none()
        {
            *lost = Some(label.into());
        }
        self.request_stop();
    }

    pub(super) fn lost_source(&self) -> Option<String> {
        self.lost.lock().ok().and_then(|lost| lost.clone())
    }

    /// Stores a capture level for the audio readers. Unknown ids are remembered so a source
    /// that starts later still picks up the level the user selected.
    pub(super) fn set_gain(&self, id: &str, percent: u8) {
        if let Ok(mut gains) = self.gains.lock() {
            gains.insert(id.to_string(), percent.min(AudioVolume::MAX_PERCENT));
        }
    }

    /// The current capture level for a source; 100% when the user never changed it.
    pub(super) fn gain(&self, id: &str) -> u8 {
        self.gains.lock().ok().and_then(|gains| gains.get(id).copied()).unwrap_or(100)
    }
}

/// Startup information returned to the controller once every part of the session is live.
pub(super) struct StartInfo {
    pub(super) sources: Vec<(String, String)>,
    pub(super) mix_first: bool,
    pub(super) session_path: Option<std::path::PathBuf>,
}

/// Rejects settings that cannot be applied before any hardware is opened.
fn validate_settings(settings: &CaptureSettings) -> Result<()> {
    anyhow::ensure!(!settings.target_id.trim().is_empty(), "Choose a window or display to capture");
    anyhow::ensure!(
        settings.quality.width > 0 && settings.quality.height > 0 && settings.quality.fps > 0,
        "The selected capture quality is not valid"
    );
    anyhow::ensure!(settings.replay_seconds > 0, "The replay duration must be greater than zero");
    anyhow::ensure!(
        settings.audio_source_ids.iter().all(|id| !id.trim().is_empty()),
        "An audio source is missing its id"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use laqtah_contract::Quality;

    fn settings(mode: CaptureMode) -> CaptureSettings {
        CaptureSettings {
            target_id: "window:game.exe:GameWindow:Game".into(),
            mode,
            quality: Quality { width: 1920, height: 1080, fps: 30 },
            ..Default::default()
        }
    }

    #[test]
    fn full_session_settings_are_accepted_before_hardware_opens() {
        assert!(validate_settings(&settings(CaptureMode::Session)).is_ok());
        assert!(validate_settings(&settings(CaptureMode::Replay)).is_ok());
    }

    #[test]
    fn missing_targets_and_quality_are_still_refused() {
        let mut invalid = settings(CaptureMode::Session);
        invalid.target_id.clear();
        assert!(validate_settings(&invalid).is_err());
        let mut invalid = settings(CaptureMode::Session);
        invalid.quality.fps = 0;
        assert!(validate_settings(&invalid).is_err());
    }
}
