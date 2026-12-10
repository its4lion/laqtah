//! Capture-worker sequencing and command loop.
//!
//! The worker owns the FFmpeg child, the replay ring and the thread handles. It creates audio
//! source threads first (so their named-pipe servers exist), starts WGC, spawns FFmpeg only
//! after both are ready, then starts the streams. Any failure unwinds in reverse order and no
//! target/source is substituted.

use super::audio::{self, AudioInfo, SourceHandle};
use super::capture;
use super::encoder::{self, Encoder};
use super::picker;
use super::replay::Ring;
use super::{Command, Shared, StartInfo};
use anyhow::{Context, Result, anyhow, bail};
use laqtah_contract::CaptureSettings;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub(super) fn run(
    settings: CaptureSettings,
    inbox: PathBuf,
    commands: Receiver<Command>,
    ready: SyncSender<Result<StartInfo>>,
    shared: Arc<Shared>,
) {
    match start(&settings, &inbox, &shared) {
        Ok(mut session) => {
            if !shared.mark_running() {
                session.shutdown();
                let _ = ready.send(Err(anyhow!("The capture stopped during startup")));
                return;
            }
            if ready
                .send(Ok(StartInfo {
                    sources: session.sources.clone(),
                    mix_first: session.mix_first,
                }))
                .is_err()
            {
                session.shutdown();
                return;
            }
            command_loop(&mut session, commands, &shared);
        }
        Err(error) => {
            let _ = ready.send(Err(error));
        }
    }
    // Covers a normal command-loop exit as well as a startup failure; the controller's
    // `is_running` must not remain true after the worker thread is gone.
    shared.request_stop();
}

struct Session {
    encoder: Option<Encoder>,
    ring: Arc<Mutex<Ring>>,
    capture: Option<std::thread::JoinHandle<()>>,
    audio: Vec<std::thread::JoinHandle<()>>,
    sources: Vec<(String, String)>,
    mix_first: bool,
    inbox: PathBuf,
    shared: Arc<Shared>,
}

impl Drop for Session {
    fn drop(&mut self) {
        // A panic in the command loop must not leave the encoder job or capture threads alive.
        // The normal shutdown path has already cleared these options.
        self.shared.request_stop();
        if let Some(encoder) = self.encoder.take() {
            encoder.stop();
        }
    }
}

impl Session {
    fn shutdown(&mut self) {
        self.shared.request_stop();
        // Stop FFmpeg first so a capture/audio thread blocked in a pipe write is released
        // before the worker joins it.
        if let Some(encoder) = self.encoder.take() {
            encoder.stop();
        }
        let capture = self.capture.take();
        if let Some(capture) = capture {
            let _ = capture.join();
        }
        for audio in self.audio.drain(..) {
            let _ = audio.join();
        }
    }
}

fn start(
    settings: &CaptureSettings,
    inbox: &std::path::Path,
    shared: &Arc<Shared>,
) -> Result<Session> {
    let (ffmpeg, _ffprobe) = encoder::ensure_sidecars()?;
    let target = picker::resolve(&settings.target_id)?;
    let output_width = even(settings.quality.width.max(2));
    let output_height = even(settings.quality.height.max(2));

    let max_bytes = (settings.estimated_payload_megabytes() * 1.35 * 1024.0 * 1024.0)
        .clamp(64.0 * 1024.0 * 1024.0, 8.0 * 1024.0 * 1024.0 * 1024.0) as usize;
    let ring = Arc::new(Mutex::new(Ring::new(settings.replay_seconds, max_bytes)));

    let mut parts = Parts::default();
    let mut sources = Vec::new();
    for id in &settings.audio_source_ids {
        shared.set_gain(id, settings.audio_volume(id));
    }
    for (index, source_id) in settings.audio_source_ids.iter().enumerate() {
        let pipe_path = format!(r"\\.\pipe\laqtah-{}-{}-a{index}", std::process::id(), nonce());
        let handle = match audio::spawn(source_id.clone(), pipe_path.clone(), shared.clone()) {
            Ok(handle) => handle,
            Err(error) => {
                parts.cleanup(shared);
                return Err(error);
            }
        };
        let SourceHandle { ready, go, started, join } = handle;
        let info = match ready.recv_timeout(Duration::from_secs(20)) {
            Ok(Ok(info)) => info,
            Ok(Err(error)) => {
                shared.request_stop();
                let _ = go.send(());
                let _ = join.join();
                parts.cleanup(shared);
                bail!("{error}");
            }
            Err(error) => {
                shared.request_stop();
                let _ = go.send(());
                let _ = join.join();
                parts.cleanup(shared);
                bail!("The audio source {source_id} did not open: {error}");
            }
        };
        sources.push((info.id.clone(), info.label.clone()));
        parts.audio.push(PendingAudio { info, pipe_path, go, started, join });
    }

    let (capture_ready_tx, capture_ready_rx) = std::sync::mpsc::sync_channel(4);
    let (capture_stdin_tx, capture_stdin_rx) = std::sync::mpsc::sync_channel(1);
    let (capture_started_tx, capture_started_rx) = std::sync::mpsc::sync_channel(4);
    let capture_join = match capture::spawn(capture::Args {
        target,
        output_width,
        output_height,
        fps: settings.quality.fps.max(1),
        shared: shared.clone(),
        ready: capture_ready_tx,
        stdin: capture_stdin_rx,
        started: capture_started_tx,
    }) {
        Ok(join) => join,
        Err(error) => {
            parts.cleanup(shared);
            return Err(error);
        }
    };
    parts.capture = Some(capture_join);
    parts.stdin_tx = Some(capture_stdin_tx);
    match capture_ready_rx.recv_timeout(Duration::from_secs(20)) {
        Ok(Ok(_size)) => {}
        Ok(Err(error)) => {
            parts.cleanup(shared);
            bail!("{error}");
        }
        Err(error) => {
            parts.cleanup(shared);
            bail!("The WGC capture did not open: {error}");
        }
    }

    let audio_inputs: Vec<_> = parts
        .audio
        .iter()
        .map(|audio| audio::AudioInput {
            pipe_path: audio.pipe_path.clone(),
            sample_rate: audio.info.sample_rate,
        })
        .collect();
    let encoder = match Encoder::start(
        &ffmpeg,
        settings,
        output_width,
        output_height,
        &audio_inputs,
        ring.clone(),
        shared.clone(),
    ) {
        Ok(encoder) => encoder,
        Err(error) => {
            parts.cleanup(shared);
            return Err(error);
        }
    };
    parts.encoder = Some(encoder);

    let stdin = parts.encoder.as_mut().and_then(Encoder::take_stdin);
    match stdin {
        Some(stdin) => {
            if parts.stdin_tx.take().is_some_and(|sender| sender.send(stdin).is_err()) {
                parts.cleanup(shared);
                bail!("The video capture thread stopped before receiving FFmpeg stdin");
            }
        }
        None => {
            parts.cleanup(shared);
            bail!("FFmpeg did not expose a video input pipe");
        }
    }

    for audio in &parts.audio {
        let _ = audio.go.send(());
    }
    match capture_started_rx.recv_timeout(Duration::from_secs(20)) {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            parts.cleanup(shared);
            bail!("{error}");
        }
        Err(error) => {
            parts.cleanup(shared);
            bail!("The WGC capture did not start: {error}");
        }
    }
    for audio in &parts.audio {
        match audio.started.recv_timeout(Duration::from_secs(20)) {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                parts.cleanup(shared);
                bail!("{error}");
            }
            Err(error) => {
                parts.cleanup(shared);
                bail!("An audio source did not start: {error}");
            }
        }
    }

    let audio_threads = parts.audio.drain(..).map(|audio| audio.join).collect();
    let capture = parts.capture.take();
    let encoder = parts.encoder.take();
    Ok(Session {
        encoder,
        ring,
        capture,
        audio: audio_threads,
        sources,
        mix_first: settings.has_compatibility_mix(),
        inbox: inbox.to_path_buf(),
        shared: shared.clone(),
    })
}

#[derive(Default)]
struct Parts {
    capture: Option<std::thread::JoinHandle<()>>,
    stdin_tx: Option<SyncSender<std::process::ChildStdin>>,
    audio: Vec<PendingAudio>,
    encoder: Option<Encoder>,
}

struct PendingAudio {
    #[allow(dead_code)]
    info: AudioInfo,
    pipe_path: String,
    go: SyncSender<()>,
    started: Receiver<Result<(), String>>,
    join: std::thread::JoinHandle<()>,
}

impl Parts {
    fn cleanup(&mut self, shared: &Shared) {
        shared.request_stop();
        drop(self.stdin_tx.take());
        if let Some(encoder) = self.encoder.take() {
            encoder.stop();
        }
        for audio in &self.audio {
            let _ = audio.go.send(());
        }
        for audio in self.audio.drain(..) {
            let _ = audio.join.join();
        }
        if let Some(capture) = self.capture.take() {
            let _ = capture.join();
        }
    }
}

fn command_loop(session: &mut Session, commands: Receiver<Command>, shared: &Shared) {
    loop {
        if shared.stop_requested() {
            session.shutdown();
            return;
        }
        match commands.recv_timeout(Duration::from_millis(100)) {
            Ok(Command::Save { seconds, reply }) => {
                let result = save(session, seconds);
                let _ = reply.send(result);
            }
            Ok(Command::Stop { reply }) => {
                session.shutdown();
                let _ = reply.send(Ok(()));
                return;
            }
            Ok(Command::SetVolume { id, percent }) => shared.set_gain(&id, percent),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                session.shutdown();
                return;
            }
        }
    }
}

fn save(session: &Session, seconds: Option<u64>) -> Result<PathBuf> {
    if session.shared.stop_requested() {
        bail!("The capture is no longer running; start it again before saving");
    }
    let candidate = session
        .ring
        .lock()
        .map_err(|_| anyhow!("The replay buffer lock was poisoned"))?
        .snapshot(seconds)
        .context("The replay buffer has no complete encoded segment yet")?;
    let (ffmpeg, ffprobe) = encoder::ensure_sidecars()?;
    let expected = session.sources.len() + usize::from(session.mix_first);
    encoder::remux_and_probe(&ffmpeg, &ffprobe, &candidate, expected, &session.inbox)
}

fn nonce() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

fn even(value: u32) -> u32 {
    if value.is_multiple_of(2) { value } else { value.saturating_sub(1).max(2) }
}
