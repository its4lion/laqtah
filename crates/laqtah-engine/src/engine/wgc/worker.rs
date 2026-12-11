//! Capture-worker sequencing and command loop.
//!
//! The worker owns the FFmpeg child, the replay ring and the thread handles. It creates audio
//! source threads first (so their named-pipe servers exist), starts WGC, spawns FFmpeg only
//! after both are ready, then starts the streams. Any failure unwinds in reverse order and no
//! target/source is substituted.

use super::audio::{self, AudioInfo, SourceHandle};
use super::capture;
use super::encoder::{self, Encoder, Output};
use super::picker;
use super::{Command, Shared, StartInfo};
use crate::engine::replay::Ring;
use crate::engine::replay_disk;
use anyhow::{Context, Result, anyhow, bail};
use laqtah_contract::{
    CaptureMode, CaptureSettings, ReplayStorage, SESSION_SAVE_MESSAGE, VideoCodec,
};
use std::path::{Path, PathBuf};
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
                let _ = session.shutdown();
                let _ = ready.send(Err(anyhow!("The capture stopped during startup")));
                return;
            }
            if ready
                .send(Ok(StartInfo {
                    sources: session.sources.clone(),
                    mix_first: session.mix_first,
                    session_path: session.session.as_ref().map(|output| output.path.clone()),
                }))
                .is_err()
            {
                let _ = session.shutdown();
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
    ring: Option<Arc<Mutex<Ring>>>,
    capture: Option<std::thread::JoinHandle<()>>,
    audio: Vec<std::thread::JoinHandle<()>>,
    sources: Vec<(String, String)>,
    mix_first: bool,
    inbox: PathBuf,
    shared: Arc<Shared>,
    mode: CaptureMode,
    /// The intermediate Matroska file a full session writes until `stop` finalizes it.
    session: Option<SessionOutput>,
}

/// One full-session output file and the save id shared with its final name.
struct SessionOutput {
    id: String,
    path: PathBuf,
}

impl Drop for Session {
    fn drop(&mut self) {
        // A panic in the command loop must not leave the encoder job or capture threads alive.
        // The normal shutdown path has already cleared these options. An unfinished session
        // file is deliberately preserved because it is still readable Matroska.
        self.shared.request_stop();
        if let Some(encoder) = self.encoder.take() {
            encoder.stop();
        }
        self.cleanup_ring();
    }
}

impl Session {
    /// Stops the capture and returns the finalized full-session file, if this was a session.
    ///
    /// Replay mode keeps the previous shutdown order: kill FFmpeg first so a capture or audio
    /// thread blocked in a pipe write is released before it is joined. Session mode does the
    /// opposite: signal every producer, join them so stdin and the audio pipes close, then let
    /// FFmpeg finalize the file before remuxing, probing and renaming it.
    fn shutdown(&mut self) -> Result<Option<PathBuf>> {
        self.shared.request_stop();
        if self.mode.is_session() {
            self.join_producers();
            let Some(encoder) = self.encoder.take() else {
                self.cleanup_ring();
                return Ok(None);
            };
            let Some(session) = self.session.take() else {
                encoder.stop();
                self.cleanup_ring();
                return Ok(None);
            };
            let written = encoder.finish_session().map_err(|error| {
                session_failure(&session.path, error, "finalizing the full session")
            })?;
            let (ffmpeg, ffprobe) = encoder::ensure_sidecars().map_err(|error| {
                session_failure(&session.path, error, "reading the bundled media tools")
            })?;
            let expected = self.sources.len() + usize::from(self.mix_first);
            let final_path = encoder::finalize_session(
                &ffmpeg,
                &ffprobe,
                &written,
                expected,
                &self.inbox,
                &session.id,
            )
            .map_err(|error| {
                session_failure(&session.path, error, "validating the full session")
            })?;
            self.cleanup_ring();
            return Ok(Some(final_path));
        }

        if let Some(encoder) = self.encoder.take() {
            encoder.stop();
        }
        self.join_producers();
        self.cleanup_ring();
        Ok(None)
    }

    fn join_producers(&mut self) {
        if let Some(capture) = self.capture.take() {
            let _ = capture.join();
        }
        for audio in self.audio.drain(..) {
            let _ = audio.join();
        }
    }

    /// Removes a disk replay's temporary file after the encoder reader has released its handle.
    /// If the lock is poisoned, the next start's stale sweep removes it instead.
    fn cleanup_ring(&self) {
        if let Some(ring) = &self.ring
            && let Ok(mut ring) = ring.lock()
        {
            ring.cleanup();
        }
    }
}

/// Names the preserved intermediate file when a session cannot be finalized.
fn session_failure(path: &Path, error: anyhow::Error, stage: &str) -> anyhow::Error {
    anyhow!(
        "{error:#}. The unfinished full-session file was preserved at {} after {stage} failed; \
         it was not added to the library.",
        path.display()
    )
}

fn start(
    settings: &CaptureSettings,
    inbox: &std::path::Path,
    shared: &Arc<Shared>,
) -> Result<Session> {
    // A previous controller or capture crash may have left a disk replay file behind. The
    // sweep only touches the private replay prefix and runs before this session creates one.
    if let Err(error) = replay_disk::sweep_stale(inbox) {
        eprintln!("Laqtah could not remove stale replay files: {error:#}");
    }

    let (ffmpeg, _ffprobe) = encoder::ensure_sidecars()?;
    let target = picker::resolve(&settings.target_id)?;
    let output_width = even(settings.quality.width.max(2));
    let output_height = even(settings.quality.height.max(2));

    // A full session is one continuous Matroska file. Matroska is deliberately used for every
    // codec: a crash or forced stop leaves readable clusters, while an unfinalized MP4 can lose
    // the index needed to open it. The replay ring is not created for session mode.
    let session = if settings.is_session() {
        let id = encoder::save_id();
        let path = encoder::snapshot_path(inbox, &id, true);
        Some(SessionOutput { id, path })
    } else {
        None
    };
    let max_bytes = (settings.estimated_payload_megabytes() * 1.35 * 1024.0 * 1024.0)
        .clamp(64.0 * 1024.0 * 1024.0, 8.0 * 1024.0 * 1024.0 * 1024.0) as usize;
    // The controller resolves Auto before starting the engine. Treat an unresolved Auto as RAM
    // rather than opening a disk ring the user did not explicitly select.
    let ring = if session.is_some() {
        None
    } else if settings.replay_storage == ReplayStorage::Disk {
        if matches!(settings.codec, VideoCodec::Vp8 | VideoCodec::Vp9) {
            bail!(
                "Disk replay is not implemented for VP8/VP9 yet. Choose RAM storage or an \
                 H.264, HEVC, or AV1 codec; disk replay will not silently fall back to RAM or \
                 another codec."
            );
        }
        let path = replay_disk::new_path(inbox);
        Some(Arc::new(Mutex::new(Ring::new_disk(path, settings.replay_seconds, max_bytes)?)))
    } else {
        Some(Arc::new(Mutex::new(Ring::new(settings.replay_seconds, max_bytes))))
    };
    let output = match &session {
        Some(session) => Output::Session { path: session.path.clone() },
        None => Output::Replay {
            ring: ring.clone().context("The replay ring was not created")?,
        },
    };

    let mut parts = Parts::default();
    parts.session_path = session.as_ref().map(|session| session.path.clone());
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
        output,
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
    parts.session_path = None;
    Ok(Session {
        encoder,
        ring,
        capture,
        audio: audio_threads,
        sources,
        mix_first: settings.has_compatibility_mix(),
        inbox: inbox.to_path_buf(),
        shared: shared.clone(),
        mode: settings.mode,
        session,
    })
}

#[derive(Default)]
struct Parts {
    capture: Option<std::thread::JoinHandle<()>>,
    stdin_tx: Option<SyncSender<std::process::ChildStdin>>,
    audio: Vec<PendingAudio>,
    encoder: Option<Encoder>,
    /// The session file to remove if startup fails before it becomes a live session.
    session_path: Option<PathBuf>,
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
        if let Some(path) = self.session_path.take()
            && let Err(error) = std::fs::remove_file(&path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!(
                "Laqtah could not remove the failed full-session file {}: {error}",
                path.display()
            );
        }
    }
}

fn command_loop(session: &mut Session, commands: Receiver<Command>, shared: &Shared) {
    loop {
        if shared.stop_requested() {
            let _ = session.shutdown();
            return;
        }
        match commands.recv_timeout(Duration::from_millis(100)) {
            Ok(Command::Save { seconds, reply }) => {
                let result = save(session, seconds);
                let _ = reply.send(result);
            }
            Ok(Command::Stop { reply }) => {
                let result = session.shutdown();
                let _ = reply.send(result);
                return;
            }
            Ok(Command::SetVolume { id, percent }) => shared.set_gain(&id, percent),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                let _ = session.shutdown();
                return;
            }
        }
    }
}

fn save(session: &Session, seconds: Option<u64>) -> Result<PathBuf> {
    if session.mode.is_session() {
        bail!("{SESSION_SAVE_MESSAGE}");
    }
    if session.shared.stop_requested() {
        bail!("The capture is no longer running; start it again before saving");
    }
    let ring = session
        .ring
        .as_ref()
        .context("The replay buffer is not available for this capture")?;
    let (ffmpeg, ffprobe) = encoder::ensure_sidecars()?;
    let expected = session.sources.len() + usize::from(session.mix_first);
    let ring = ring.lock().map_err(|_| anyhow!("The replay buffer lock was poisoned"))?;
    if ring.is_disk() {
        let id = encoder::save_id();
        let snapshot = encoder::snapshot_path(&session.inbox, &id, false);
        // The ring lock covers only the range copy. Remuxing and probing run after it is
        // released so the encoder reader resumes as soon as the snapshot is on disk.
        let written = ring.write_disk_snapshot(seconds, &snapshot)?;
        drop(ring);
        if written.is_none() {
            bail!("The replay buffer has no complete encoded segment yet");
        }
        encoder::validate_snapshot_file(&snapshot)?;
        encoder::finalize_candidate(
            &ffmpeg,
            &ffprobe,
            &snapshot,
            false,
            expected,
            &session.inbox,
            &id,
        )
    } else {
        let candidate = ring
            .snapshot(seconds)?
            .context("The replay buffer has no complete encoded segment yet")?;
        drop(ring);
        encoder::remux_and_probe(&ffmpeg, &ffprobe, &candidate, expected, &session.inbox)
    }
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
