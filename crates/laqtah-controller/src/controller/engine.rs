//! The engine thread: one platform engine at a time, its file never trusted before validation.

use super::*;
use laqtah_engine::engine::{self, Recorder, SaveOutcome};
use laqtah_media::library::{self, Library};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TryRecvError};

pub enum Action {
    Start(CaptureSettings),
    Stop,
    Quit,
    Save(SaveRequest),
    Library(PathBuf),
    AudioVolume { id: String, percent: u8 },
}
pub struct Request {
    pub action: Action,
    pub reply: SyncSender<Result<Reply>>,
    /// Signalled once a save request has been accepted (or refused) by the engine.
    ///
    /// A detached save replies only when its worker finishes. The controller releases its
    /// recorder-wide busy flag on this signal so status, volume and stop requests reach the
    /// engine while the worker runs. Other actions leave it empty.
    pub accepted: Option<SyncSender<()>>,
}

/// How often the health of the audio selection is checked while a capture runs.
const HEALTH_EVERY: Duration = Duration::from_secs(3);

/// How long the loop waits for a request when no save is running.
const LOOP_TICK: Duration = Duration::from_millis(300);

/// Bound for the whole detached save worker.
///
/// GSR itself gives up on one save-replay exchange after 240 s. The watchdog sits above that
/// so GSR's own specific error wins, and below the controller's 300 s command wait so the
/// timeout below reaches the person instead of a generic queue error.
pub(crate) const SAVE_WATCHDOG: Duration = Duration::from_secs(270);

/// The message shown when the watchdog, not GSR, had to end the wait.
pub(crate) const SAVE_TIMEOUT_MESSAGE: &str =
    "The capture engine did not confirm the save in time; the capture is still running";

/// A late success is filed by the worker before the watchdog can see it. Recording it as the
/// last save lets the window refresh the library without pretending the original request
/// succeeded a second time.
const SAVE_LATE_SUCCESS_MESSAGE: &str =
    "The save finished after the timeout; the clip was still added to the library.";
const SAVE_ALREADY_RUNNING: &str = "A save is already running";
const SAVE_STILL_RUNNING: &str = "A save is still running";

/// Everything one save needs after the recorder has been detached.
///
/// The worker never holds the recorder: sources and mix layout are snapshots, the library is
/// the engine's current (unchanged while a session runs) library, and the settings and game
/// name describe the session at the moment the request was accepted. Volume changes made
/// while the worker runs apply to the next save, as they did before.
pub(crate) struct SaveContext {
    pub seconds: Option<u64>,
    pub request_id: String,
    pub requested_at_unix: u64,
    pub library: Library,
    pub sources: Vec<(String, String)>,
    pub mixed: bool,
    pub captures_audio_gain: bool,
    /// Microphone positions inside the audio track list, in recording order. The first audio
    /// track is the compatibility mix when `mixed` is set, so these positions account for it.
    pub microphone_tracks: Vec<usize>,
    pub settings: Option<CaptureSettings>,
    pub game: Option<String>,
    /// Shared with the engine loop for the state transitions around the reply.
    pub state: Arc<Mutex<CaptureState>>,
}

/// What a finished save worker hands back to the engine thread.
pub(crate) struct SaveCompletion {
    pub result: SaveResult,
    pub clip: ClipSummary,
}

/// Runs the platform save and the shared post-processing away from the engine loop.
pub(crate) trait SavePipeline: Send + Sync {
    fn finish(&self, context: SaveContext, saved: Result<SaveOutcome>) -> Result<SaveCompletion>;
}

/// The production pipeline: GSR writes the file, then the controller probes, validates,
/// applies application gains, writes metadata and adopts the clip.
struct LiveSavePipeline;

impl SavePipeline for LiveSavePipeline {
    fn finish(&self, context: SaveContext, saved: Result<SaveOutcome>) -> Result<SaveCompletion> {
        let save = saved.map_err(|error| anyhow::anyhow!(save_failure_message(&error)))?;
        let info = laqtah_media::media::probe(&laqtah_media::tools::ffprobe(), &save.path)?;
        if !context.mixed
            && !context.captures_audio_gain
            && let Some(settings) = context.settings.as_ref()
        {
            let gains = app_gains(&info, &context.sources, settings);
            if !gains.is_empty() {
                laqtah_media::audio_gain::apply_audio_gains(
                    &save.path,
                    &info,
                    &gains,
                    settings.audio_bitrate_kbps,
                )?;
            }
        }
        // The mono-input setting is a save-time transform on both engines. A compatibility mix
        // stays stereo; only the separately recorded microphone tracks are downmixed.
        if let Some(settings) = context.settings.as_ref()
            && settings.mic_mono
            && !context.microphone_tracks.is_empty()
        {
            laqtah_media::audio_gain::apply_audio_mono(
                &save.path,
                &info,
                &context.microphone_tracks,
                settings.audio_bitrate_kbps,
            )?;
        }
        let video_streams = info.video_streams().len();
        let audio_streams = info.audio_streams().len();
        let expected_audio = context.sources.len() + usize::from(context.mixed);
        if video_streams != 1 || audio_streams != expected_audio || info.duration_seconds <= 0.0 {
            bail!(
                "{}",
                stream_layout_failure(
                    video_streams,
                    audio_streams,
                    expected_audio,
                    info.duration_seconds,
                    &save.path,
                )
            );
        }
        let id = library::new_clip_id();
        let metadata = library::metadata_with_mix(
            &id,
            &info,
            &context.sources,
            context.game.as_deref(),
            context.mixed,
        );
        let clip = context.library.adopt(&save.path, context.game.as_deref(), metadata)?;
        if let Ok(mut state) = context.state.lock() {
            // A late success still belongs to the library even though its timeout reply has
            // already been sent. The engine keeps the timeout message in `error`.
            state.last_saved = Some(clip.clone());
        }
        Ok(SaveCompletion {
            result: SaveResult {
                request_id: context.request_id,
                clip_id: clip.clip_id.clone(),
                path: clip.path.clone(),
                duration_seconds: clip.duration_seconds,
                requested_at_unix: context.requested_at_unix,
                completed_at_unix: library::unix_seconds(),
                audio_track_count: clip.audio_labels.len(),
            },
            clip,
        })
    }
}

/// Accepts the controller's handshake even when a save is refused before it starts.
struct AcceptOnDrop(Option<SyncSender<()>>);
impl Drop for AcceptOnDrop {
    fn drop(&mut self) {
        if let Some(accepted) = self.0.take() {
            let _ = accepted.send(());
        }
    }
}

/// One save handed to a worker thread.
struct ActiveSave {
    completion: Receiver<Result<SaveCompletion>>,
    reply: Option<SyncSender<Result<Reply>>>,
    worker: Option<std::thread::JoinHandle<()>>,
    deadline: std::time::Instant,
    timed_out: bool,
}

impl ActiveSave {
    fn send_reply(&mut self, reply: Result<Reply>) {
        if let Some(channel) = self.reply.take() {
            let _ = channel.send(reply);
        }
    }
}

pub fn run(
    rx: Receiver<Request>,
    state: Arc<Mutex<CaptureState>>,
    library: Library,
    busy: Arc<AtomicBool>,
    save_active: Arc<AtomicBool>,
) {
    run_loop(
        rx,
        state,
        library,
        busy,
        save_active,
        Arc::new(LiveSavePipeline),
        None,
        SAVE_WATCHDOG,
        LOOP_TICK,
    );
}

#[allow(clippy::too_many_arguments)]
fn run_loop(
    rx: Receiver<Request>,
    state: Arc<Mutex<CaptureState>>,
    mut library: Library,
    busy: Arc<AtomicBool>,
    save_active: Arc<AtomicBool>,
    pipeline: Arc<dyn SavePipeline>,
    initial_engine: Option<Box<dyn Recorder + Send>>,
    watchdog: Duration,
    tick: Duration,
) {
    let mut engine = initial_engine;
    let mut started = engine.as_ref().map(|_| std::time::Instant::now());
    let mut volumes: Option<crate::audio_volume::AppliedVolumes> = None;
    // Source-ordered microphone positions for this session, from the capabilities that
    // validated its start. The save pipeline adds the mix offset.
    let mut microphone_positions: Vec<usize> = Vec::new();
    let mut last_healthy = std::time::Instant::now();
    let mut save: Option<ActiveSave> = None;
    loop {
        drain_save(&mut save, &state, &save_active);
        if let Some(active) = save.as_mut()
            && !active.timed_out
            && std::time::Instant::now() >= active.deadline
        {
            active.timed_out = true;
            if let Ok(mut state) = state.lock() {
                state.error = Some(SAVE_TIMEOUT_MESSAGE.into());
            }
            active.send_reply(Err(anyhow::anyhow!(SAVE_TIMEOUT_MESSAGE)));
        }
        let wait = save
            .as_ref()
            .filter(|active| !active.timed_out)
            .map(|active| {
                active.deadline.saturating_duration_since(std::time::Instant::now()).min(tick)
            })
            .unwrap_or(tick)
            .max(Duration::from_millis(1));
        match rx.recv_timeout(wait) {
            Ok(request) => {
                // Collect a result that landed while the loop was waiting, so a second save or
                // stop is not refused after its worker already finished.
                drain_save(&mut save, &state, &save_active);
                let quit_requested = matches!(&request.action, Action::Quit);
                let Request { action, reply, accepted } = request;
                let mut reply = Some(reply);
                let _accepted = AcceptOnDrop(accepted);
                let result = (|| -> Result<Reply> {
                    match action {
                        Action::Library(path) => {
                            if save.is_some() {
                                bail!("{SAVE_STILL_RUNNING}");
                            }
                            if engine.is_some() {
                                bail!("Stop recording before moving the library");
                            }
                            let next = Library::new(path.clone());
                            next.ensure_root()?;
                            let used = next.disk_usage();
                            let free = laqtah_media::library::free_bytes(next.root());
                            let root_text = path.to_string_lossy().into_owned();
                            laqtah_storage::config_file::update(|config| {
                                config.library.root = root_text.clone();
                                Ok(())
                            })?;
                            library = next;
                            Ok(Reply::Library {
                                root: path.to_string_lossy().into(),
                                used_bytes: Some(used),
                                free_bytes: free,
                                limit_bytes: None,
                                trash_retention_days:
                                    laqtah_storage::settings::StoredSettings::load().map_or(
                                        laqtah_contract::DEFAULT_TRASH_RETENTION_DAYS,
                                        |settings| settings.trash_retention_days,
                                    ),
                            })
                        }
                        Action::Start(mut settings) => {
                            if save.is_some() {
                                bail!(
                                    "{SAVE_STILL_RUNNING}; wait for it to finish before starting a new capture"
                                );
                            }
                            let caps = validate(&settings)?;
                            let start_microphones = microphone_positions_for(&settings, &caps);
                            if engine.is_some() {
                                bail!(
                                    "Stop recording before applying changes; this discards unsaved replay history"
                                );
                            }
                            let memory = crate::system::memory_info(library.root());
                            if settings.is_session() {
                                validate_session_disk(&settings, &memory)?;
                                // A session always writes to disk, so the replay ring choice is
                                // meaningless and must not RAM-guard the start.
                                settings.replay_storage = ReplayStorage::Disk;
                            } else {
                                resolve_replay_storage(&mut settings, &memory)?;
                            }
                            if let Ok(mut s) = state.lock() {
                                s.status = CaptureStatus::Starting;
                                s.error = None;
                            }
                            let inbox = library.root().join("Capture Inbox");
                            // Audio levels are set before the engine opens the sources, and are
                            // restored on every way out of the session. A refusal never stops it.
                            let applied = crate::audio_volume::AppliedVolumes::apply(&settings);
                            let mut recorder = engine::strategy();
                            if let Err(error) = recorder.start(&settings, &inbox) {
                                applied.restore();
                                return Err(error);
                            }
                            engine = Some(recorder);
                            volumes = Some(applied);
                            microphone_positions = start_microphones;
                            started = Some(std::time::Instant::now());
                            if let Err(error) = laqtah_storage::state::update(|runtime| {
                                runtime.capture = Some(settings.clone());
                            }) {
                                if let Some(mut recorder) = engine.take() {
                                    let _ = recorder.stop();
                                }
                                if let Some(applied) = volumes.take() {
                                    applied.restore();
                                }
                                started = None;
                                return Err(error);
                            }
                            let mut s =
                                state.lock().map_err(|_| anyhow::anyhow!("State unavailable"))?;
                            s.mode = settings.mode;
                            s.settings = Some(settings.clone());
                            s.status = if settings.is_session() {
                                CaptureStatus::Recording
                            } else {
                                CaptureStatus::Filling
                            };
                            s.started_at_unix = Some(library::unix_seconds());
                            s.buffer_seconds = settings.replay_seconds;
                            s.available_seconds_estimate = 0;
                            Ok(Reply::Started { state: s.clone() })
                        }
                        Action::Stop | Action::Quit => {
                            if save.is_some() {
                                bail!("{SAVE_STILL_RUNNING}");
                            }
                            let (settings, game) = match state.lock() {
                                Ok(state) => {
                                    let settings = state.settings.clone();
                                    let game = settings
                                        .as_ref()
                                        .and_then(|settings| settings.game_name.clone())
                                        .filter(|name| !name.trim().is_empty());
                                    (settings, game)
                                }
                                Err(_) => (None, None),
                            };
                            let requested_at_unix = library::unix_seconds();
                            let mut finished_session = None;
                            let stopped = (|| -> Result<()> {
                                let Some(mut recorder) = engine.take() else {
                                    return Ok(());
                                };
                                let mode = recorder.mode();
                                let session_path = recorder.recording_path();
                                if mode.is_session() && !recorder.is_running() {
                                    bail!("{}", session_failure_message(session_path.as_deref()));
                                }
                                let sources = recorder.sources().to_vec();
                                let mixed = recorder.has_compatibility_mix();
                                let captures_audio_gain = recorder.captures_audio_gain();
                                let outcome = recorder.stop().map_err(|error| {
                                    if mode.is_session() {
                                        match session_path.as_deref() {
                                            Some(path) => anyhow::anyhow!(
                                                "Stopping the full session failed: {error:#}. The unfinished file was preserved at {} and was not added to the library.",
                                                path.display()
                                            ),
                                            None => error,
                                        }
                                    } else {
                                        error
                                    }
                                })?;
                                let Some(saved) = outcome else {
                                    return Ok(());
                                };
                                validate_session_outcome(&saved)?;
                                let path = saved.path.clone();
                                let context = SaveContext {
                                    seconds: None,
                                    request_id: format!(
                                        "session-{}",
                                        laqtah_media::library::unix_millis()
                                    ),
                                    requested_at_unix,
                                    library: library.clone(),
                                    sources,
                                    mixed,
                                    captures_audio_gain,
                                    microphone_tracks: audio_track_positions(
                                        &microphone_positions,
                                        mixed,
                                    ),
                                    settings,
                                    game,
                                    state: state.clone(),
                                };
                                let completion = pipeline.finish(context, Ok(saved)).map_err(
                                    |error| {
                                        anyhow::anyhow!(
                                            "The full session was written to {} but could not be validated or added to the library: {error:#}. The file was preserved; if the capture engine did not finish it, it may be unfinalized.",
                                            path.display()
                                        )
                                    },
                                )?;
                                if let Ok(mut state) = state.lock() {
                                    state.last_saved = Some(completion.clip.clone());
                                }
                                finished_session = Some(completion.result);
                                Ok(())
                            })();
                            if let Some(applied) = volumes.take() {
                                applied.restore();
                            }
                            started = None;
                            microphone_positions.clear();
                            stopped?;
                            let mut s =
                                state.lock().map_err(|_| anyhow::anyhow!("State unavailable"))?;
                            s.status = CaptureStatus::Stopped;
                            s.available_seconds_estimate = 0;
                            s.started_at_unix = None;
                            s.error = None;
                            Ok(match finished_session {
                                Some(result) => Reply::SessionSaved { result },
                                None => Reply::Stopped,
                            })
                        }
                        Action::AudioVolume { id, percent } => {
                            if let Some(applied) = volumes.as_mut() {
                                applied.apply_one(&id, percent);
                            }
                            if let Some(recorder) = engine.as_mut() {
                                recorder.set_audio_volume(&id, percent);
                            }
                            // The saved file is levelled from the latest value, not the value
                            // the session started with.
                            if let Ok(mut s) = state.lock()
                                && let Some(settings) = s.settings.as_mut()
                            {
                                settings.set_audio_volume(&id, percent);
                            }
                            Ok(Reply::Stopped)
                        }
                        Action::Save(request) => {
                            if save.is_some() {
                                bail!("{SAVE_ALREADY_RUNNING}");
                            }
                            let session_mode = state.lock().is_ok_and(|state| {
                                state.mode.is_session()
                                    || state
                                        .settings
                                        .as_ref()
                                        .is_some_and(CaptureSettings::is_session)
                            });
                            if session_mode {
                                bail!("{SESSION_SAVE_MESSAGE}");
                            }
                            // The save key and tray can fire between sessions. There is no
                            // replay to save then, so accept the request as a quiet no-op
                            // instead of turning the idle recorder into a failure state.
                            let Some(recorder) = engine.as_mut() else {
                                return Ok(Reply::Stopped);
                            };
                            if request.seconds.is_some_and(|n| n == 0 || n > 86400) {
                                bail!("Invalid replay save duration");
                            }
                            let storage_limit = super::Controller::library_limit_bytes();
                            if storage_limit > 0 && library.disk_usage() >= storage_limit {
                                bail!(
                                    "Library storage limit reached. Increase the limit in Settings or free up space."
                                );
                            }
                            let requested_at_unix = library::unix_seconds();
                            let (settings, game) = match state.lock() {
                                Ok(state) => {
                                    let settings = state.settings.clone();
                                    let game = settings
                                        .as_ref()
                                        .and_then(|settings| settings.game_name.clone())
                                        .filter(|name| !name.trim().is_empty());
                                    (settings, game)
                                }
                                Err(_) => (None, None),
                            };
                            let context = SaveContext {
                                seconds: request.seconds,
                                request_id: request.request_id,
                                requested_at_unix,
                                library: library.clone(),
                                sources: recorder.sources().to_vec(),
                                mixed: recorder.has_compatibility_mix(),
                                captures_audio_gain: recorder.captures_audio_gain(),
                                microphone_tracks: audio_track_positions(
                                    &microphone_positions,
                                    recorder.has_compatibility_mix(),
                                ),
                                settings,
                                game,
                                state: state.clone(),
                            };
                            if let Some(job) = recorder.detach_save()? {
                                if let Ok(mut state) = state.lock() {
                                    state.status = CaptureStatus::Saving;
                                }
                                let (tx, completed) = mpsc::channel();
                                let worker_pipeline = pipeline.clone();
                                let worker = std::thread::Builder::new()
                                    .name("laqtah-save".into())
                                    .spawn(move || {
                                        let seconds = context.seconds;
                                        let result = std::panic::catch_unwind(
                                            std::panic::AssertUnwindSafe(|| {
                                                let saved = job.save(seconds);
                                                worker_pipeline.finish(context, saved)
                                            }),
                                        )
                                        .unwrap_or_else(|_| {
                                            Err(anyhow::anyhow!(
                                                "The save worker stopped unexpectedly"
                                            ))
                                        });
                                        let _ = tx.send(result);
                                    })
                                    .context("Could not start the save worker")?;
                                save_active.store(true, Ordering::SeqCst);
                                save = Some(ActiveSave {
                                    completion: completed,
                                    reply: reply.take(),
                                    worker: Some(worker),
                                    deadline: std::time::Instant::now() + watchdog,
                                    timed_out: false,
                                });
                                // The final reply belongs to the worker now.
                                return Ok(Reply::Stopped);
                            }
                            // Windows keeps the synchronous fallback for this batch: the
                            // pipeline still runs on this thread and replies exactly once.
                            if let Ok(mut state) = state.lock() {
                                state.status = CaptureStatus::Saving;
                            }
                            let saved = recorder.save(context.seconds);
                            let completion = pipeline.finish(context, saved)?;
                            if let Ok(mut state) = state.lock() {
                                state.last_saved = Some(completion.clip.clone());
                                state.error = None;
                            }
                            Ok(Reply::Saved { result: completion.result })
                        }
                    }
                })();
                if let Err(e) = &result
                    && let Ok(mut s) = state.lock()
                {
                    s.error = Some(format!("{e:#}"));
                    if engine.is_none() {
                        s.status = CaptureStatus::Failed;
                    }
                }
                let quit = quit_requested && save.is_none();
                refresh(&mut engine, &mut volumes, &state, started, save.is_some());
                busy.store(false, Ordering::SeqCst);
                if let Some(reply) = reply {
                    let _ = reply.send(result);
                }
                if quit {
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                refresh(&mut engine, &mut volumes, &state, started, save.is_some());
                // Never tear the engine down while a save is using its socket. A source that
                // was lost is still reported by the next check after the save finishes.
                if engine.is_some() && save.is_none() && last_healthy.elapsed() > HEALTH_EVERY {
                    last_healthy = std::time::Instant::now();
                    let lost = engine.as_mut().and_then(|recorder| recorder.lost_source());
                    if let Some(label) = lost {
                        if let Some(mut recorder) = engine.take() {
                            let _ = recorder.stop();
                        }
                        if let Some(applied) = volumes.take() {
                            applied.restore();
                        }
                        started = None;
                        if let Ok(mut s) = state.lock() {
                            s.status = CaptureStatus::Failed;
                            s.error = Some(format!(
                                "Audio source lost: {label}. Recording stopped; no substitute was selected."
                            ));
                            s.available_seconds_estimate = 0;
                        }
                    }
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                join_save_on_exit(&mut save, &save_active);
                if let Some(mut recorder) = engine.take() {
                    let _ = recorder.stop();
                }
                if let Some(applied) = volumes.take() {
                    applied.restore();
                }
                break;
            }
        }
    }
}

/// Applies a worker result exactly once, if one is ready.
///
/// A completion that arrives after the watchdog already answered is not sent as a second
/// reply. A late success is still recorded as `last_saved` because the worker has already
/// adopted the clip into the library; a late failure only updates `error`. This keeps one
/// reply per request without hiding a file that really was written.
fn drain_save(
    save: &mut Option<ActiveSave>,
    state: &Mutex<CaptureState>,
    save_active: &AtomicBool,
) {
    let completion = match save.as_ref().map(|active| active.completion.try_recv()) {
        None | Some(Err(TryRecvError::Empty)) => return,
        Some(Ok(completion)) => completion,
        Some(Err(TryRecvError::Disconnected)) => {
            Err(anyhow::anyhow!("The save worker stopped without reporting a result"))
        }
    };
    let mut active = save.take().expect("the save was checked above");
    if let Some(worker) = active.worker.take() {
        let _ = worker.join();
    }
    save_active.store(false, Ordering::SeqCst);
    match completion {
        Ok(done) => {
            if let Ok(mut state) = state.lock() {
                state.last_saved = Some(done.clip);
                state.error = active.timed_out.then(|| SAVE_LATE_SUCCESS_MESSAGE.to_string());
            }
            if !active.timed_out {
                active.send_reply(Ok(Reply::Saved { result: done.result }));
            }
        }
        Err(error) => {
            let message = format!("{error:#}");
            if let Ok(mut state) = state.lock() {
                state.error = Some(message.clone());
            }
            if !active.timed_out {
                active.send_reply(Err(anyhow::anyhow!(message)));
            }
        }
    }
}

/// Waits for a detached worker before the engine releases its process.
fn join_save_on_exit(save: &mut Option<ActiveSave>, save_active: &AtomicBool) {
    let Some(mut active) = save.take() else { return };
    let _ = active.completion.recv();
    if let Some(worker) = active.worker.take() {
        let _ = worker.join();
    }
    save_active.store(false, Ordering::SeqCst);
}
fn refresh(
    engine: &mut Option<Box<dyn Recorder + Send>>,
    volumes: &mut Option<crate::audio_volume::AppliedVolumes>,
    state: &Mutex<CaptureState>,
    started: Option<std::time::Instant>,
    saving: bool,
) {
    let alive = engine
        .as_mut()
        .is_some_and(|recorder: &mut Box<dyn Recorder + Send>| recorder.is_running());
    let session_path = engine.as_ref().and_then(|recorder| recorder.recording_path());
    if let Ok(mut s) = state.lock() {
        if engine.is_some() && !alive {
            s.status = CaptureStatus::Failed;
            s.error = Some(if s.mode.is_session() {
                session_failure_message(session_path.as_deref())
            } else {
                "Capture stopped unexpectedly. Unsaved replay history was lost.".into()
            });
            s.available_seconds_estimate = 0;
            *engine = None;
            if let Some(applied) = volumes.take() {
                applied.restore();
            }
        } else if alive {
            let elapsed = started.map(|t| t.elapsed().as_secs()).unwrap_or(0) as u32;
            s.available_seconds_estimate = elapsed.min(s.buffer_seconds);
            s.status = if saving {
                CaptureStatus::Saving
            } else if s.mode.is_session() {
                CaptureStatus::Recording
            } else if elapsed >= s.buffer_seconds {
                CaptureStatus::Ready
            } else {
                CaptureStatus::Filling
            };
        }
    }
}
fn validate(settings: &CaptureSettings) -> Result<Capabilities> {
    let caps = capabilities::capabilities()?;
    validate_against(settings, &caps)?;
    Ok(caps)
}

/// Positions of the selected microphone sources in recording order.
///
/// A microphone is a source whose capability kind is `Input` or `DefaultInput`; labels and id
/// prefixes are not trusted. The positions index the selected source list, before the optional
/// first compatibility mix.
fn microphone_positions_for(settings: &CaptureSettings, caps: &Capabilities) -> Vec<usize> {
    settings
        .audio_source_ids
        .iter()
        .enumerate()
        .filter(|(_, id)| {
            caps.audio_sources.iter().any(|source| {
                source.id == **id
                    && matches!(source.kind, AudioSourceKind::Input | AudioSourceKind::DefaultInput)
            })
        })
        .map(|(position, _)| position)
        .collect()
}

/// Converts source positions into audio-track positions, accounting for the first mix stream.
fn audio_track_positions(source_positions: &[usize], mixed: bool) -> Vec<usize> {
    source_positions.iter().map(|position| position + usize::from(mixed)).collect()
}

/// Resolves the requested storage mode against this machine before the engine is opened.
///
/// The settings are only changed on success; a refused session leaves the caller's requested
/// mode untouched and the engine untouched.
fn resolve_replay_storage(settings: &mut CaptureSettings, memory: &MemoryInfo) -> Result<()> {
    let resolved =
        settings.resolve_replay_storage(memory).map_err(|message| anyhow::anyhow!(message))?;
    settings.replay_storage = resolved;
    Ok(())
}

/// Refuses a full session without the minimum room it may start with.
///
/// The configured bitrate can fill more than this minimum; `session_disk_warning` reports that
/// separately instead of pretending the estimate is a hard requirement, because session length
/// is chosen by the person pressing Stop.
fn validate_session_disk(settings: &CaptureSettings, memory: &MemoryInfo) -> Result<()> {
    let free_mb = memory.disk_free_mb as f64;
    if free_mb < CaptureSettings::SESSION_MIN_DISK_MB {
        bail!(
            "Full session recording needs at least {:.0} MB free in the library folder, but only {} MB is available. Free space or choose another library folder.",
            CaptureSettings::SESSION_MIN_DISK_MB,
            memory.disk_free_mb,
        );
    }
    if let Some(warning) = session_disk_warning(settings, memory) {
        eprintln!("{warning}");
    }
    Ok(())
}

/// The explicit warning when one hour at the configured bitrate is larger than the free space.
fn session_disk_warning(settings: &CaptureSettings, memory: &MemoryInfo) -> Option<String> {
    let hour_mb = settings.session_hour_megabytes();
    (hour_mb > memory.disk_free_mb as f64).then(|| {
        format!(
            "Full session recording has about {} MB free in the library folder; one hour at the configured bitrate is about {:.0} MB, so a long session can fill the disk.",
            memory.disk_free_mb, hour_mb
        )
    })
}

/// A session stop must find a finalized, non-empty file; nothing partial is ever adopted.
fn validate_session_outcome(outcome: &SaveOutcome) -> Result<()> {
    let path = &outcome.path;
    let metadata = std::fs::metadata(path).map_err(|error| {
        anyhow::anyhow!(
            "The full session file is missing at {} ({error}). It was not finalized and nothing was added to the library.",
            path.display()
        )
    })?;
    if metadata.len() == 0 {
        bail!(
            "The full session file at {} is empty, so it was not finalized. Nothing was added to the library; the file was preserved.",
            path.display()
        );
    }
    Ok(())
}

/// The crash message for a full session: the unfinished file is named and never adopted.
fn session_failure_message(path: Option<&std::path::Path>) -> String {
    match path {
        Some(path) => format!(
            "Full session recording stopped unexpectedly. The unfinished file was preserved at {} and was not added to the library.",
            path.display()
        ),
        None => "Full session recording stopped unexpectedly. The unfinished file was not added to the library.".into(),
    }
}

fn validate_against(settings: &CaptureSettings, caps: &Capabilities) -> Result<()> {
    if settings.is_session() && !caps.supports_session_recording {
        bail!("Full session recording is not available with this capture engine yet");
    }
    if !caps.capture_targets.iter().any(|t| t.id == settings.target_id) {
        bail!("Choose an available monitor or desktop portal");
    }
    if !(2..=3600).contains(&settings.replay_seconds)
        || !(3000..=100_000).contains(&settings.video_bitrate_kbps)
        || !(64..=320).contains(&settings.audio_bitrate_kbps)
    {
        bail!("Replay duration/bitrate is outside the supported range");
    }
    if !caps.qualities.iter().any(|q| {
        q.width == settings.quality.width
            && q.height == settings.quality.height
            && q.fps == settings.quality.fps
    }) {
        bail!("Unsupported recording quality");
    }
    if caps.max_audio_tracks.is_some_and(|max| settings.audio_track_count() > max) {
        bail!("The selected layout exceeds the backend's audio-track capacity");
    }
    let mut ids = std::collections::HashSet::new();
    for id in &settings.audio_source_ids {
        if !ids.insert(id) || !caps.audio_sources.iter().any(|s| &s.id == id) {
            bail!("Audio source is duplicated or missing: {id}");
        }
    }
    if settings.has_compatibility_mix() {
        let selected =
            caps.audio_sources.iter().filter(|s| ids.contains(&s.id)).collect::<Vec<_>>();
        if selected.iter().any(|s| s.kind == AudioSourceKind::Application)
            && selected.iter().any(|s| {
                matches!(
                    s.kind,
                    AudioSourceKind::OutputMonitor
                        | AudioSourceKind::Output
                        | AudioSourceKind::DefaultOutput
                )
            })
        {
            bail!(
                "Application audio may already be in an output-device mix. For a compatibility mix, select applications plus inputs, or device sources only, to avoid doubling sound."
            );
        }
    }
    Ok(())
}

/// Maps the engine's save error to a specific, actionable message. The underlying text is
/// matched instead of hidden: GSR reports an empty/keyframe-less buffer, disk errors and socket
/// timeouts through different channels, and the person needs to know which one happened.
pub(crate) fn save_failure_message(error: &anyhow::Error) -> String {
    let text = format!("{error:#}").to_ascii_lowercase();
    if ["no space left", "disk full", "enospc", "quota exceeded"]
        .iter()
        .any(|needle| text.contains(needle))
    {
        return "The disk is full, so Laqtah could not write the replay. Free space or choose another library folder, then save again.".into();
    }
    if [
        "timed out",
        "timeout",
        "did not finish in time",
        "did not confirm",
        "would block",
        "resource temporarily unavailable",
    ]
    .iter()
    .any(|needle| text.contains(needle))
    {
        return SAVE_TIMEOUT_MESSAGE.into();
    }
    if [
        "keyframe",
        "key frame",
        "empty buffer",
        "replay is empty",
        "no frames",
        "no video frames",
        "not enough data",
    ]
    .iter()
    .any(|needle| text.contains(needle))
    {
        return "The replay buffer is empty or has no keyframe yet, so there is nothing to save. Let the recording fill for a moment and try again.".into();
    }
    format!("{error:#}")
}

/// The distinct message for a file whose streams do not match the selected audio layout.
pub(crate) fn stream_layout_failure(
    video_streams: usize,
    audio_streams: usize,
    expected_audio: usize,
    duration_seconds: f64,
    path: &std::path::Path,
) -> String {
    format!(
        "The capture engine saved an unexpected stream layout: found {video_streams} video and {audio_streams} audio tracks, expected 1 video and {expected_audio} audio ({duration_seconds:.1} s). The file was preserved at {}.",
        path.display()
    )
}

/// The saved audio stream and linear factor for every application source with a non-default
/// level. Only used when the capture path did not already apply the level.
fn app_gains(
    info: &laqtah_contract::MediaInfo,
    sources: &[(String, String)],
    settings: &CaptureSettings,
) -> Vec<(u32, f32)> {
    let audio = info.audio_streams();
    sources
        .iter()
        .enumerate()
        .filter_map(|(index, (id, _))| {
            if !id.starts_with("app:") {
                return None;
            }
            let percent = settings.audio_volume(id);
            if percent == 100 {
                return None;
            }
            audio.get(index).map(|stream| (stream.index, f32::from(percent) / 100.0))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use laqtah_engine::engine::DetachedSave;
    use std::sync::{
        Condvar,
        mpsc::{self, Receiver, Sender},
    };

    /// A recorder that hands every save to the injected pipeline and never blocks the loop.
    struct FakeRecorder {
        sources: Vec<(String, String)>,
        detached: bool,
        stopped: Arc<AtomicBool>,
        mode: CaptureMode,
        session_path: Option<std::path::PathBuf>,
        running: bool,
    }

    impl Recorder for FakeRecorder {
        fn start(&mut self, _settings: &CaptureSettings, _inbox: &std::path::Path) -> Result<()> {
            Ok(())
        }

        fn sources(&self) -> &[(String, String)] {
            &self.sources
        }

        fn mode(&self) -> CaptureMode {
            self.mode
        }

        fn recording_path(&self) -> Option<std::path::PathBuf> {
            self.mode.is_session().then(|| self.session_path.clone()).flatten()
        }

        fn has_compatibility_mix(&self) -> bool {
            false
        }

        fn save(&mut self, _seconds: Option<u64>) -> Result<SaveOutcome> {
            bail!("the test recorder is detached")
        }

        fn stop(&mut self) -> Result<Option<SaveOutcome>> {
            self.stopped.store(true, Ordering::SeqCst);
            if self.mode.is_session() {
                Ok(Some(SaveOutcome {
                    path: self
                        .session_path
                        .clone()
                        .unwrap_or_else(|| std::path::PathBuf::from("/tmp/laqtah-session.mkv")),
                    reply_latency: Duration::ZERO,
                }))
            } else {
                Ok(None)
            }
        }

        fn is_running(&mut self) -> bool {
            self.running
        }

        fn lost_source(&mut self) -> Option<String> {
            None
        }

        fn detach_save(&mut self) -> Result<Option<Box<dyn DetachedSave>>> {
            Ok(self.detached.then(|| Box::new(FakeDetachedSave) as Box<dyn DetachedSave>))
        }
    }

    struct FakeDetachedSave;
    impl DetachedSave for FakeDetachedSave {
        fn save(self: Box<Self>, _seconds: Option<u64>) -> Result<SaveOutcome> {
            Ok(SaveOutcome {
                path: std::path::PathBuf::from("/tmp/laqtah-fake-save.mp4"),
                reply_latency: Duration::ZERO,
            })
        }
    }

    /// Holds a fake save worker until the test releases it, and reports when it started.
    struct Gate {
        open: Mutex<bool>,
        changed: Condvar,
        started: Mutex<Sender<()>>,
    }

    impl Gate {
        fn new() -> (Arc<Self>, Receiver<()>) {
            let (started, receiver) = mpsc::channel();
            (
                Arc::new(Self {
                    open: Mutex::new(false),
                    changed: Condvar::new(),
                    started: Mutex::new(started),
                }),
                receiver,
            )
        }

        fn signal_started(&self) {
            let _ = self.started.lock().map(|started| started.send(()));
        }

        fn wait(&self) {
            let mut open = self.open.lock().unwrap();
            while !*open {
                open = self.changed.wait(open).unwrap();
            }
        }

        fn release(&self) {
            *self.open.lock().unwrap() = true;
            self.changed.notify_all();
        }
    }

    struct FakePipeline {
        gate: Arc<Gate>,
        fail: bool,
    }

    impl SavePipeline for FakePipeline {
        fn finish(
            &self,
            context: SaveContext,
            _saved: Result<SaveOutcome>,
        ) -> Result<SaveCompletion> {
            self.gate.signal_started();
            self.gate.wait();
            if self.fail {
                bail!("the fake save failed");
            }
            let clip_id = "fake-clip".to_string();
            let path = "/tmp/laqtah-fake-save.mp4".to_string();
            Ok(SaveCompletion {
                result: SaveResult {
                    request_id: context.request_id.clone(),
                    clip_id: clip_id.clone(),
                    path: path.clone(),
                    duration_seconds: 1.0,
                    requested_at_unix: context.requested_at_unix,
                    completed_at_unix: library::unix_seconds(),
                    audio_track_count: context.sources.len(),
                },
                clip: ClipSummary {
                    clip_id,
                    path,
                    title: None,
                    size_bytes: None,
                    created_at_unix: 1,
                    duration_seconds: 1.0,
                    width: 1280,
                    height: 720,
                    fps: 30,
                    audio_labels: context.sources.iter().map(|(_, label)| label.clone()).collect(),
                    game: context.game.clone(),
                    favorite: false,
                },
            })
        }
    }

    struct Harness {
        requests: SyncSender<Request>,
        state: Arc<Mutex<CaptureState>>,
        save_active: Arc<AtomicBool>,
        stopped: Arc<AtomicBool>,
        gate: Arc<Gate>,
        worker: Option<std::thread::JoinHandle<()>>,
    }

    impl Harness {
        fn new(gate: Arc<Gate>, fail: bool, watchdog: Duration) -> Self {
            Self::with_mode(CaptureMode::Replay, None, gate, fail, watchdog)
        }

        fn with_mode(
            mode: CaptureMode,
            session_path: Option<std::path::PathBuf>,
            gate: Arc<Gate>,
            fail: bool,
            watchdog: Duration,
        ) -> Self {
            let settings = CaptureSettings {
                target_id: "test-monitor".into(),
                audio_source_ids: vec!["source-0".into()],
                mode,
                replay_seconds: 45,
                ..Default::default()
            };
            let state = Arc::new(Mutex::new(CaptureState {
                status: if mode.is_session() {
                    CaptureStatus::Recording
                } else {
                    CaptureStatus::Filling
                },
                mode,
                settings: Some(settings),
                buffer_seconds: 45,
                available_seconds_estimate: 10,
                started_at_unix: Some(1),
                last_saved: None,
                error: None,
                detected_game: None,
            }));
            let (requests, receiver) = mpsc::sync_channel(8);
            let busy = Arc::new(AtomicBool::new(false));
            let save_active = Arc::new(AtomicBool::new(false));
            let stopped = Arc::new(AtomicBool::new(false));
            let worker_state = state.clone();
            let worker_busy = busy.clone();
            let worker_save_active = save_active.clone();
            let worker_stopped = stopped.clone();
            let pipeline: Arc<dyn SavePipeline> =
                Arc::new(FakePipeline { gate: gate.clone(), fail });
            let worker = std::thread::spawn(move || {
                run_loop(
                    receiver,
                    worker_state,
                    Library::new(std::env::temp_dir().join("laqtah-engine-test")),
                    worker_busy,
                    worker_save_active,
                    pipeline,
                    Some(Box::new(FakeRecorder {
                        sources: vec![("source-0".into(), "Microphone".into())],
                        detached: true,
                        stopped: worker_stopped,
                        mode,
                        session_path,
                        running: true,
                    })),
                    watchdog,
                    Duration::from_millis(10),
                )
            });
            Self { requests, state, save_active, stopped, gate, worker: Some(worker) }
        }

        fn request(
            &self,
            action: Action,
            save: bool,
        ) -> (Receiver<Result<Reply>>, Option<Receiver<()>>) {
            let (reply, replies) = mpsc::sync_channel(4);
            let (accepted, acceptance) = if save {
                let (accepted, acceptance) = mpsc::sync_channel(1);
                (Some(accepted), Some(acceptance))
            } else {
                (None, None)
            };
            self.requests.send(Request { action, reply, accepted }).unwrap();
            (replies, acceptance)
        }

        fn status(&self) -> CaptureStatus {
            self.state.lock().unwrap().status
        }

        fn wait_for_status(&self, wanted: CaptureStatus) {
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while self.status() != wanted {
                assert!(std::time::Instant::now() < deadline, "status stayed {:?}", self.status());
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            self.gate.release();
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while self.save_active.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            let (reply, _replies) = mpsc::sync_channel(1);
            let _ = self.requests.try_send(Request { action: Action::Quit, reply, accepted: None });
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
        }
    }

    fn save_request(request_id: &str) -> Action {
        Action::Save(SaveRequest { request_id: request_id.into(), seconds: None })
    }

    #[cfg(unix)]
    #[test]
    fn the_save_watchdog_sits_above_gsr_and_below_the_controller_wait() {
        assert!(SAVE_WATCHDOG > laqtah_session::SAVE_TIMEOUT);
        assert!(SAVE_WATCHDOG < crate::controller::COMMAND_WAIT);
    }

    #[test]
    fn status_and_volume_are_served_while_a_save_is_blocked() {
        let (gate, started) = Gate::new();
        let harness = Harness::new(gate.clone(), false, Duration::from_secs(30));
        let (saved, accepted) = harness.request(save_request("one"), true);
        accepted.unwrap().recv_timeout(Duration::from_secs(1)).unwrap();
        started.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(harness.status(), CaptureStatus::Saving);

        let (volume, _) =
            harness.request(Action::AudioVolume { id: "source-0".into(), percent: 40 }, false);
        assert!(matches!(
            volume.recv_timeout(Duration::from_secs(1)).unwrap().unwrap(),
            Reply::Stopped
        ));
        assert_eq!(
            harness.state.lock().unwrap().settings.as_ref().unwrap().audio_volume("source-0"),
            40
        );

        harness.gate.release();
        assert!(matches!(
            saved.recv_timeout(Duration::from_secs(2)).unwrap().unwrap(),
            Reply::Saved { result } if result.request_id == "one"
        ));
        harness.wait_for_status(CaptureStatus::Filling);
        assert!(harness.state.lock().unwrap().last_saved.is_some());
    }

    #[test]
    fn a_save_while_idle_is_a_quiet_no_op() {
        let (gate, _started) = Gate::new();
        let harness = Harness::new(gate, false, Duration::from_secs(30));
        let (stop, _) = harness.request(Action::Stop, false);
        assert!(matches!(
            stop.recv_timeout(Duration::from_secs(1)).unwrap().unwrap(),
            Reply::Stopped
        ));
        harness.wait_for_status(CaptureStatus::Stopped);

        let (reply, accepted) = harness.request(save_request("idle"), true);
        accepted.unwrap().recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(matches!(
            reply.recv_timeout(Duration::from_secs(1)).unwrap().unwrap(),
            Reply::Stopped
        ));
        let state = harness.state.lock().unwrap();
        assert_eq!(state.status, CaptureStatus::Stopped);
        assert!(state.error.is_none(), "{:?}", state.error);
        assert!(state.last_saved.is_none());
    }

    #[test]
    fn a_second_save_is_rejected_and_each_request_gets_one_reply() {
        let (gate, _started) = Gate::new();
        let harness = Harness::new(gate.clone(), false, Duration::from_secs(30));
        let (first_replies, first_accepted) = harness.request(save_request("first"), true);
        first_accepted.unwrap().recv_timeout(Duration::from_secs(1)).unwrap();

        let (second_replies, second_accepted) = harness.request(save_request("second"), true);
        second_accepted.unwrap().recv_timeout(Duration::from_secs(1)).unwrap();
        let second = second_replies.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(
            matches!(second, Err(error) if format!("{error:#}").contains("A save is already running"))
        );
        assert!(matches!(first_replies.try_recv(), Err(mpsc::TryRecvError::Empty)));

        harness.gate.release();
        let first = first_replies.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
        assert!(matches!(first, Reply::Saved { result } if result.request_id == "first"));
        assert!(first_replies.try_recv().is_err());
        assert!(second_replies.try_recv().is_err());
    }

    #[test]
    fn stop_is_refused_while_a_save_is_running_and_works_after_it_finishes() {
        let (gate, _started) = Gate::new();
        let harness = Harness::new(gate.clone(), false, Duration::from_secs(30));
        let (saved, accepted) = harness.request(save_request("stop-safety"), true);
        accepted.unwrap().recv_timeout(Duration::from_secs(1)).unwrap();

        let (stop, _) = harness.request(Action::Stop, false);
        let stop = stop.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(
            matches!(stop, Err(error) if format!("{error:#}").contains("A save is still running"))
        );
        assert!(!harness.stopped.load(Ordering::SeqCst));
        assert_eq!(harness.status(), CaptureStatus::Saving);

        harness.gate.release();
        assert!(matches!(
            saved.recv_timeout(Duration::from_secs(2)).unwrap().unwrap(),
            Reply::Saved { .. }
        ));
        let (stop, _) = harness.request(Action::Stop, false);
        assert!(matches!(
            stop.recv_timeout(Duration::from_secs(1)).unwrap().unwrap(),
            Reply::Stopped
        ));
        assert!(harness.stopped.load(Ordering::SeqCst));
    }

    fn session_file(name: &str, contents: &[u8]) -> std::path::PathBuf {
        let path =
            std::env::temp_dir().join(format!("laqtah-session-{name}-{}.mkv", std::process::id()));
        std::fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn stopping_a_session_adopts_the_finished_file_like_a_save() {
        let path = session_file("adopted", b"finalized mkv bytes");
        let (gate, _started) = Gate::new();
        gate.release();
        let harness = Harness::with_mode(
            CaptureMode::Session,
            Some(path.clone()),
            gate,
            false,
            Duration::from_secs(30),
        );
        let (reply, _) = harness.request(Action::Stop, false);
        match reply.recv_timeout(Duration::from_secs(2)).unwrap().unwrap() {
            Reply::SessionSaved { result } => {
                assert_eq!(result.clip_id, "fake-clip");
                assert!(result.path.ends_with("laqtah-fake-save.mp4"));
            }
            other => panic!("expected a session save, got {other:?}"),
        }
        assert!(harness.stopped.load(Ordering::SeqCst));
        assert_eq!(harness.status(), CaptureStatus::Stopped);
        assert_eq!(
            harness.state.lock().unwrap().last_saved.as_ref().map(|clip| clip.clip_id.as_str()),
            Some("fake-clip")
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_session_save_request_is_refused_before_the_engine_is_touched() {
        let (gate, _started) = Gate::new();
        gate.release();
        let harness = Harness::with_mode(
            CaptureMode::Session,
            Some(session_file("save-refusal", b"bytes")),
            gate,
            false,
            Duration::from_secs(30),
        );
        let (reply, _) = harness.request(save_request("session-save"), true);
        let error = reply.recv_timeout(Duration::from_secs(2)).unwrap().unwrap_err();
        assert!(format!("{error:#}").contains(SESSION_SAVE_MESSAGE), "{error:#}");
        assert!(!harness.save_active.load(Ordering::SeqCst));
        assert!(!harness.stopped.load(Ordering::SeqCst));
        let (stop, _) = harness.request(Action::Stop, false);
        let _ = stop.recv_timeout(Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn an_empty_or_missing_session_file_is_never_adopted() {
        for (path, needle) in [
            (session_file("empty", b""), "empty"),
            (
                std::env::temp_dir()
                    .join(format!("laqtah-session-missing-{}.mkv", std::process::id())),
                "missing",
            ),
        ] {
            let (gate, _started) = Gate::new();
            gate.release();
            let harness = Harness::with_mode(
                CaptureMode::Session,
                Some(path.clone()),
                gate,
                false,
                Duration::from_secs(30),
            );
            let (reply, _) = harness.request(Action::Stop, false);
            let error = reply.recv_timeout(Duration::from_secs(2)).unwrap().unwrap_err();
            let message = format!("{error:#}");
            assert!(message.contains(needle), "{message}");
            assert_eq!(harness.status(), CaptureStatus::Failed);
            assert!(harness.state.lock().unwrap().last_saved.is_none());
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn a_failed_session_adoption_preserves_the_file_and_reports_failure() {
        let path = session_file("failed-adopt", b"finalized mkv bytes");
        let (gate, _started) = Gate::new();
        gate.release();
        let harness = Harness::with_mode(
            CaptureMode::Session,
            Some(path.clone()),
            gate,
            true,
            Duration::from_secs(30),
        );
        let (reply, _) = harness.request(Action::Stop, false);
        let error = reply.recv_timeout(Duration::from_secs(2)).unwrap().unwrap_err();
        assert!(format!("{error:#}").contains("could not be validated"), "{error:#}");
        assert_eq!(harness.status(), CaptureStatus::Failed);
        assert!(harness.state.lock().unwrap().last_saved.is_none());
        assert!(path.exists(), "the finished file must be preserved");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn the_watchdog_reports_a_timeout_once_and_a_late_success_is_adopted_silently() {
        let (gate, _started) = Gate::new();
        let harness = Harness::new(gate.clone(), false, Duration::from_millis(120));
        let (saved, accepted) = harness.request(save_request("slow"), true);
        accepted.unwrap().recv_timeout(Duration::from_secs(1)).unwrap();

        let timeout = saved.recv_timeout(Duration::from_secs(2)).unwrap();
        let message = match timeout {
            Err(error) => format!("{error:#}"),
            Ok(reply) => panic!("the watchdog claimed a save: {reply:?}"),
        };
        assert!(message.contains("did not confirm the save in time"));
        assert!(message.contains("capture is still running"));
        assert_eq!(harness.status(), CaptureStatus::Saving);
        assert!(harness.save_active.load(Ordering::SeqCst));
        assert_eq!(harness.state.lock().unwrap().error.as_deref(), Some(SAVE_TIMEOUT_MESSAGE));

        // The worker is still alive, so a second save is still refused.
        let (second, second_accepted) = harness.request(save_request("too-soon"), true);
        second_accepted.unwrap().recv_timeout(Duration::from_secs(1)).unwrap();
        let second = second.recv_timeout(Duration::from_secs(1)).unwrap();
        assert!(
            matches!(second, Err(error) if format!("{error:#}").contains("A save is already running"))
        );

        harness.gate.release();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while harness.save_active.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!harness.save_active.load(Ordering::SeqCst));
        assert!(harness.state.lock().unwrap().last_saved.is_some());
        // One reply only: the timeout. The late success only updates the state/library.
        assert!(saved.try_recv().is_err());
        harness.wait_for_status(CaptureStatus::Filling);
    }

    #[test]
    fn a_failed_save_keeps_the_capture_running_and_answers_once() {
        let (gate, _started) = Gate::new();
        let harness = Harness::new(gate.clone(), true, Duration::from_secs(30));
        gate.release();
        let (saved, accepted) = harness.request(save_request("fails"), true);
        accepted.unwrap().recv_timeout(Duration::from_secs(1)).unwrap();
        let saved = saved.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(saved, Err(error) if format!("{error:#}").contains("fake save failed")));
        assert_eq!(harness.state.lock().unwrap().error.as_deref(), Some("the fake save failed"));
        harness.wait_for_status(CaptureStatus::Filling);
        let (stop, _) = harness.request(Action::Stop, false);
        assert!(matches!(
            stop.recv_timeout(Duration::from_secs(1)).unwrap().unwrap(),
            Reply::Stopped
        ));
    }

    fn selection(count: usize) -> (CaptureSettings, Capabilities) {
        let settings = CaptureSettings {
            target_id: "test-monitor".into(),
            audio_source_ids: (0..count).map(|ix| format!("source-{ix}")).collect(),
            replay_seconds: 45,
            ..Default::default()
        };
        let caps = Capabilities {
            capture_targets: vec![CaptureTarget {
                id: "test-monitor".into(),
                label: "Test".into(),
                kind: CaptureTargetKind::Monitor,
                native_width: None,
                native_height: None,
            }],
            qualities: vec![settings.quality],
            audio_sources: settings
                .audio_source_ids
                .iter()
                .map(|id| AudioSource {
                    id: id.clone(),
                    label: id.clone(),
                    kind: AudioSourceKind::Input,
                })
                .collect(),
            max_audio_tracks: None,
            supports_session_recording: true,
            ..Default::default()
        };
        (settings, caps)
    }

    #[test]
    fn microphone_tracks_are_found_by_capability_kind_not_by_id_prefix() {
        let settings = CaptureSettings {
            audio_source_ids: vec![
                "app:Game".into(),
                "default_input".into(),
                "usb-mic".into(),
                "game-bus".into(),
            ],
            ..Default::default()
        };
        let caps = Capabilities {
            audio_sources: vec![
                AudioSource {
                    id: "app:Game".into(),
                    label: "Game".into(),
                    kind: AudioSourceKind::Application,
                },
                AudioSource {
                    id: "default_input".into(),
                    label: "Default microphone".into(),
                    kind: AudioSourceKind::DefaultInput,
                },
                AudioSource {
                    id: "usb-mic".into(),
                    label: "USB microphone".into(),
                    kind: AudioSourceKind::Input,
                },
                AudioSource {
                    id: "game-bus".into(),
                    label: "Game bus".into(),
                    kind: AudioSourceKind::OutputMonitor,
                },
            ],
            ..Default::default()
        };
        assert_eq!(microphone_positions_for(&settings, &caps), [1, 2]);
        assert_eq!(audio_track_positions(&[1, 2], false), [1, 2]);
        assert_eq!(audio_track_positions(&[1, 2], true), [2, 3]);
        assert!(microphone_positions_for(&CaptureSettings::default(), &caps).is_empty());
    }

    #[test]
    fn app_levels_map_to_the_saved_audio_streams() {
        let info = laqtah_contract::MediaInfo {
            format_name: "mov,mp4".into(),
            duration_seconds: 10.0,
            size_bytes: 1_000,
            streams: (0..4)
                .map(|index| laqtah_contract::StreamInfo {
                    index,
                    codec_type: if index == 0 { "video" } else { "audio" }.into(),
                    codec_name: "aac".into(),
                    width: None,
                    height: None,
                    avg_frame_rate: None,
                    channels: None,
                    sample_rate: None,
                    title: None,
                    start_seconds: 0.0,
                })
                .collect(),
        };
        let sources = vec![
            ("app:Game".to_string(), "Game".to_string()),
            ("default_input".to_string(), "Mic".to_string()),
            ("app:Zen".to_string(), "Zen".to_string()),
        ];
        let mut settings = CaptureSettings {
            audio_source_ids: sources.iter().map(|(id, _)| id.clone()).collect(),
            ..Default::default()
        };
        settings.set_audio_volume("app:Game", 50);
        settings.set_audio_volume("default_input", 50);
        settings.set_audio_volume("app:Zen", 100);
        assert_eq!(app_gains(&info, &sources, &settings), vec![(1, 0.5)]);
    }

    #[test]
    fn linux_has_no_arbitrary_six_source_limit() {
        let (mut settings, caps) = selection(12);
        settings.audio_mix_first = true;
        assert!(validate_against(&settings, &caps).is_ok());
        assert_eq!(settings.audio_track_count(), 13);
    }

    #[test]
    fn real_backend_capacity_includes_the_compatibility_track() {
        let (mut settings, mut caps) = selection(6);
        caps.max_audio_tracks = Some(6);
        assert!(validate_against(&settings, &caps).is_ok());
        settings.audio_mix_first = true;
        assert!(validate_against(&settings, &caps).is_err());
    }

    #[test]
    fn source_identity_checks_still_apply_without_a_fixed_memory_guard() {
        let (mut settings, caps) = selection(12);
        settings.replay_seconds = 3600;
        // Duration and bitrate remain in their supported range; storage resolution, not the
        // old 2 GiB constant, decides whether the session can start.
        assert!(validate_against(&settings, &caps).is_ok());
        settings.replay_seconds = 45;
        settings.audio_source_ids[1] = settings.audio_source_ids[0].clone();
        assert!(validate_against(&settings, &caps).is_err());
        settings.audio_source_ids[1] = "missing".into();
        assert!(validate_against(&settings, &caps).is_err());
    }

    fn memory(total_mb: u64, available_mb: u64, disk_free_mb: u64, disk: bool) -> MemoryInfo {
        MemoryInfo { total_mb, available_mb, disk_free_mb, disk_replay_supported: disk }
    }

    fn long_capture() -> CaptureSettings {
        CaptureSettings {
            target_id: "test-monitor".into(),
            audio_source_ids: (0..5).map(|index| format!("source-{index}")).collect(),
            replay_seconds: 600,
            ..Default::default()
        }
    }

    #[test]
    fn storage_resolution_returns_ram_or_disk_and_never_auto() {
        let mut ram = long_capture();
        resolve_replay_storage(&mut ram, &memory(16_384, 8192, 50_000, true)).unwrap();
        assert_eq!(ram.replay_storage, ReplayStorage::Ram);

        let mut disk = long_capture();
        resolve_replay_storage(&mut disk, &memory(8192, 5000, 50_000, true)).unwrap();
        assert_eq!(disk.replay_storage, ReplayStorage::Disk);
    }

    #[test]
    fn a_refused_storage_choice_keeps_the_request_and_never_opens_the_engine() {
        let mut settings = long_capture();
        let error =
            resolve_replay_storage(&mut settings, &memory(8192, 5000, 1000, true)).unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("Auto replay storage cannot start"), "{message}");
        assert!(message.contains("guarded 3218 MB"), "{message}");
        assert!(message.contains("Disk needs about 1934 MB"), "{message}");
        assert_eq!(settings.replay_storage, ReplayStorage::Auto);

        settings.replay_storage = ReplayStorage::Disk;
        let error =
            resolve_replay_storage(&mut settings, &memory(8192, 5000, 1000, true)).unwrap_err();
        assert!(format!("{error:#}").contains("needs about 1934 MB"));
        assert_eq!(settings.replay_storage, ReplayStorage::Disk);
    }

    #[test]
    fn disk_storage_skips_the_ram_guard_but_ram_names_the_budget() {
        let (mut settings, caps) = selection(5);
        settings.replay_seconds = 600;
        assert!(validate_against(&settings, &caps).is_ok());

        settings.replay_storage = ReplayStorage::Disk;
        resolve_replay_storage(&mut settings, &memory(8192, 5000, 50_000, true)).unwrap();
        assert_eq!(settings.replay_storage, ReplayStorage::Disk);

        settings.replay_storage = ReplayStorage::Ram;
        let error =
            resolve_replay_storage(&mut settings, &memory(8192, 5000, 50_000, true)).unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("RAM replay does not fit"), "{message}");
        assert!(message.contains("RAM budget is 2048 MB"), "{message}");
    }

    #[test]
    fn a_full_session_requires_minimum_disk_and_never_uses_the_ram_guard() {
        let (mut settings, caps) = selection(5);
        settings.mode = CaptureMode::Session;
        settings.replay_seconds = 600;
        assert!(validate_against(&settings, &caps).is_ok());

        let low = memory(8192, 100, 1000, true);
        let error = validate_session_disk(&settings, &low).unwrap_err();
        assert!(format!("{error:#}").contains("needs at least 2048 MB"), "{error:#}");

        let roomy = memory(8192, 100, 50_000, true);
        assert!(validate_session_disk(&settings, &roomy).is_ok());
        // Disk is forced for the session and the RAM budget is never consulted.
        settings.replay_storage = ReplayStorage::Ram;
        assert!(validate_against(&settings, &caps).is_ok());
        settings.replay_storage = ReplayStorage::Disk;
        assert!(validate_against(&settings, &caps).is_ok());
    }

    #[test]
    fn a_session_warns_when_one_hour_exceeds_the_free_space() {
        let (settings, _caps) = selection(2);
        let hour_mb = settings.session_hour_megabytes();
        let warning =
            session_disk_warning(&settings, &memory(8192, 8192, hour_mb as u64 - 1, true));
        assert!(warning.unwrap_or_default().contains("one hour at the configured bitrate"));
        assert!(
            session_disk_warning(&settings, &memory(8192, 8192, hour_mb as u64 + 1, true))
                .is_none()
        );
    }

    #[test]
    fn an_engine_without_session_support_refuses_a_forced_full_session() {
        let (mut settings, mut caps) = selection(1);
        caps.supports_session_recording = false;
        assert!(validate_against(&settings, &caps).is_ok());
        settings.mode = CaptureMode::Session;
        let error = validate_against(&settings, &caps).unwrap_err();
        assert!(format!("{error:#}").contains("not available with this capture engine"));
    }

    #[test]
    fn a_crashed_session_is_not_adopted_and_names_the_preserved_file() {
        let path = session_file("crashed", b"partial mkv bytes");
        let state = Mutex::new(CaptureState {
            status: CaptureStatus::Recording,
            mode: CaptureMode::Session,
            settings: None,
            buffer_seconds: 0,
            available_seconds_estimate: 0,
            started_at_unix: Some(1),
            last_saved: None,
            error: None,
            detected_game: None,
        });
        let mut engine: Option<Box<dyn Recorder + Send>> = Some(Box::new(FakeRecorder {
            sources: Vec::new(),
            detached: false,
            stopped: Arc::new(AtomicBool::new(false)),
            mode: CaptureMode::Session,
            session_path: Some(path.clone()),
            running: false,
        }));
        let mut volumes = None;
        refresh(&mut engine, &mut volumes, &state, None, false);
        assert!(engine.is_none(), "a dead session must be released");
        let state = state.lock().unwrap();
        assert_eq!(state.status, CaptureStatus::Failed);
        assert!(state.last_saved.is_none(), "a partial file is never adopted");
        let error = state.error.as_deref().unwrap_or_default();
        assert!(error.contains("stopped unexpectedly"), "{error}");
        assert!(error.contains(&path.display().to_string()), "{error}");
        assert!(path.exists(), "the unfinished file is preserved");
        drop(state);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn app_and_output_overlap_is_explicit_for_a_compatibility_mix() {
        let (mut settings, mut caps) = selection(2);
        caps.audio_sources[0].kind = AudioSourceKind::Application;
        caps.audio_sources[1].kind = AudioSourceKind::OutputMonitor;
        assert!(validate_against(&settings, &caps).is_ok());
        settings.audio_mix_first = true;
        assert!(validate_against(&settings, &caps).unwrap_err().to_string().contains("doubling"));
    }

    #[test]
    fn save_failures_are_specific_for_empty_buffers_disks_and_timeouts() {
        let empty = save_failure_message(&anyhow::anyhow!(
            "gsr replied with result=\"error\" data=\"no keyframe available\""
        ));
        assert!(empty.contains("empty") && empty.contains("keyframe"));
        assert!(!empty.contains("disk"));

        let disk = save_failure_message(&anyhow::anyhow!(
            "failed to write the replay: No space left on device (os error 28)"
        ));
        assert!(disk.contains("disk is full"));
        assert!(disk.contains("Free space"));

        let timeout =
            save_failure_message(&anyhow::anyhow!("the save-replay request timed out after 300s"));
        assert!(timeout.contains("did not confirm the save in time"));
        assert!(timeout.contains("still running"));

        let other = save_failure_message(&anyhow::anyhow!("the selected source disappeared"));
        assert_eq!(other, "the selected source disappeared");

        assert_ne!(empty, disk);
        assert_ne!(disk, timeout);
    }

    #[test]
    fn a_stream_layout_failure_names_the_expected_tracks_and_preserved_file() {
        let message =
            stream_layout_failure(1, 1, 2, 12.5, std::path::Path::new("/tmp/laqtah-save.mp4"));
        assert!(message.contains("unexpected stream layout"));
        assert!(message.contains("found 1 video and 1 audio"));
        assert!(message.contains("expected 1 video and 2 audio"));
        assert!(message.contains("preserved at /tmp/laqtah-save.mp4"));
    }
}
