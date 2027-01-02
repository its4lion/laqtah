//! The thread that owns the controller conversation.
//!
//! Commands are plain typed messages, updates are applied through the Rune handle on the UI
//! thread. The worker polls status while a window is open, but closing the window only drops
//! this bridge: the controller and its replay buffer keep running.

use crate::state::{ExportOutcome, LibraryInfo, State, Update};
use laqtah_client::lifecycle;
use laqtah_contract::{
    CaptureState, Command, EditModel, ExportOptions, Reply, SaveRequest, UpdateChannel,
};
use rune::AppHandle;
#[cfg(target_os = "linux")]
use std::io::{BufRead, BufReader};
#[cfg(target_os = "linux")]
use std::process::{Command as ProcessCommand, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, RecvTimeoutError, Sender},
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long a burst of audio-server events is coalesced into one capabilities request.
#[allow(dead_code)]
pub(crate) const AUDIO_EVENT_DEBOUNCE: Duration = Duration::from_millis(300);

/// A user action queued for the controller thread.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Refresh,
    /// Re-reads capture and audio sources without touching the library or the settings toast.
    RefreshCapabilities,
    /// One Settings → Audio microphone test poll. `token` keeps late replies out of the meter.
    MicLevel {
        id: String,
        token: u64,
    },
    Retry,
    Start,
    StartWithPicker,
    Stop,
    /// Save the replay, optionally only the last `seconds`. `None` saves the full buffer.
    Save(Option<u64>),
    ConfigureShortcut,
    /// Add or update one save key. `seconds: None` is the primary full-buffer key.
    BindShortcut {
        preferred_trigger: String,
        seconds: Option<u32>,
    },
    /// Replace one configured key by removing the old trigger and binding the new one.
    RebindShortcut {
        previous_trigger: String,
        preferred_trigger: String,
        seconds: Option<u32>,
    },
    RemoveShortcut(String),
    ClearShortcuts,
    DisableShortcut,
    /// Play the save feedback tones on or off.
    SetSaveSound(bool),
    /// Start the background recorder and tray at desktop login.
    SetAutostart(bool),
    /// Read the notify-only updater state without contacting the feed.
    ReadUpdateStatus,
    /// Check the built-in release feed now.
    CheckForUpdates,
    /// Stop reporting one release version.
    SkipUpdate(String),
    /// Persist the channel and automatic-check choice.
    SetUpdateSettings {
        enabled: bool,
        channel: UpdateChannel,
    },
    ReadSettings,
    ChangeRecording(laqtah_contract::RecordingChange),
    ChangeAudioVolume {
        id: String,
        percent: u8,
    },
    SetLibrary(String),
    SetStorageLimit(u32),
    /// Days trashed clips and drafts are kept before permanent deletion; zero keeps forever.
    SetTrashRetentionDays(u32),
    /// Reads a clip's trim edits for the viewer without preparing editor media.
    LoadClipEdits(String),
    /// Opens a clip in the editor: the controller prepares its tracks and peaks.
    OpenClip(String),
    /// Prepares a clip's saved audio tracks for per-track viewer playback.
    PrepareViewerPlayback(String),
    /// Stars or unstars a clip in the library.
    SetFavorite {
        clip_id: String,
        favorite: bool,
    },
    DeleteClip(String),
    /// Restores a soft-deleted clip from durable trash.
    RestoreClip(String),
    OpenFolder(std::path::PathBuf),
    /// Asks for a still of a clip, for the library's grid.
    Thumbnail(String),
    /// Exports a clip with the given edits.
    Export(EditModel),
    /// Prepares an extra source clip for the editor timeline.
    PrepareEditorSource(String),
    /// Exports an edited clip with preset/resolution/destination options.
    ExportProject {
        edits: EditModel,
        options: ExportOptions,
    },
    /// Asks the controller to stop the running media job.
    CancelExport,
    /// Saves a trimmed copy as a new clip in the library.
    SaveClipCopy(EditModel),
    /// Rewrites this clip's own video file with the trimmed result.
    UpdateClipTrim(EditModel),
}

/// The UI side of the bridge.
#[derive(Clone)]
pub struct Bridge {
    actions: Sender<Action>,
}

impl Bridge {
    /// Creates the two ends. The receiver goes to [`Bridge::start`], or is kept by a test.
    pub fn channel() -> (Self, Receiver<Action>) {
        let (actions, receiver) = mpsc::channel();
        (Self { actions }, receiver)
    }

    pub fn actions(&self) -> Sender<Action> {
        self.actions.clone()
    }

    /// Starts the worker. The handle is used to apply updates on the UI thread.
    pub fn start(self, handle: AppHandle<State>, actions: Receiver<Action>) {
        // The audio event watcher only queues capability refreshes; it never touches Rune or the
        // UI thread. It and the controller worker share the actions channel so the refresh takes
        // the same path as the Refresh buttons.
        #[cfg(target_os = "linux")]
        {
            let watcher_actions = self.actions.clone();
            let watcher_handle = handle.clone();
            let _ = std::thread::Builder::new()
                .name("audio-event-watch".into())
                .spawn(move || watch_audio_events(watcher_handle, watcher_actions));
        }
        let _ = std::thread::Builder::new().name("controller-bridge".into()).spawn(move || {
            worker(handle, actions);
        });
    }
}

struct Link {
    online: bool,
    retry_at: Instant,
    desktop_tick: u8,
    last_saved: Option<String>,
}

impl Link {
    fn new() -> Self {
        Self { online: false, retry_at: Instant::now(), desktop_tick: 0, last_saved: None }
    }

    /// Makes sure the controller is reachable. Reports the transition once.
    fn ensure(&mut self, handle: &AppHandle<State>) -> bool {
        if self.online {
            return true;
        }
        match lifecycle::ensure_controller() {
            Ok(()) => {
                self.online = true;
                send(handle, Update::Connected);
                true
            }
            Err(error) => {
                self.online = false;
                self.retry_at = Instant::now() + Duration::from_secs(3);
                send(handle, Update::Offline(format!("{error:#}")));
                false
            }
        }
    }

    fn lost(&mut self, handle: &AppHandle<State>, error: &str) {
        let was_online = self.online;
        self.online = false;
        self.retry_at = Instant::now() + Duration::from_secs(2);
        send(handle, Update::Offline(error.to_string()));
        if was_online {
            read_local_library(handle);
        }
    }
}

fn worker(handle: AppHandle<State>, actions: Receiver<Action>) {
    let mut link = Link::new();
    send(&handle, Update::Connecting);
    if link.ensure(&handle) {
        refresh_all(&handle, &mut link);
    } else {
        read_local_library(&handle);
    }

    let mut last_status = Instant::now();
    loop {
        match actions.recv_timeout(Duration::from_millis(250)) {
            Ok(Action::Export(edits)) => export(&handle, edits),
            Ok(Action::ExportProject { edits, options }) => export_project(&handle, edits, options),
            Ok(Action::CancelExport) => {
                let _ = request(Command::CancelJob);
            }
            Ok(Action::SaveClipCopy(edits)) => {
                clip_job(&handle, ClipJob::Copy, Command::SaveClipCopy { edits })
            }
            Ok(Action::UpdateClipTrim(edits)) => {
                clip_job(&handle, ClipJob::Update, Command::UpdateClipTrim { edits })
            }
            Ok(Action::OpenFolder(path)) => open_folder(&handle, path),
            Ok(Action::Thumbnail(_)) if !link.online => {}
            Ok(action) => {
                if !link.ensure(&handle) {
                    if matches!(action, Action::Refresh | Action::Retry) {
                        read_local_library(&handle);
                    }
                    continue;
                }
                let quiet_poll = matches!(&action, Action::MicLevel { .. });
                match action {
                    Action::Refresh => refresh_library(&handle, &mut link),
                    Action::RefreshCapabilities => capabilities(&handle, &mut link),
                    Action::MicLevel { id, token } => mic_level(&handle, &mut link, id, token),
                    Action::Retry => {
                        link.online = false;
                        link.retry_at = Instant::now();
                        if link.ensure(&handle) {
                            refresh_all(&handle, &mut link);
                        }
                    }
                    Action::Start => start(&handle, &mut link, Command::StartConfiguredCapture),
                    Action::StartWithPicker => start_with_picker(&handle, &mut link),
                    Action::Stop => stop(&handle, &mut link),
                    Action::Save(seconds) => save(&handle, &mut link, seconds),
                    Action::ConfigureShortcut => {
                        shortcut(&handle, &mut link, Command::ConfigureShortcut)
                    }
                    Action::BindShortcut { preferred_trigger, seconds } => shortcut(
                        &handle,
                        &mut link,
                        Command::BindShortcut { preferred_trigger, seconds },
                    ),
                    Action::RebindShortcut { previous_trigger, preferred_trigger, seconds } => {
                        rebind_shortcut(
                            &handle,
                            &mut link,
                            previous_trigger,
                            preferred_trigger,
                            seconds,
                        )
                    }
                    Action::RemoveShortcut(trigger) => {
                        shortcut(&handle, &mut link, Command::RemoveShortcut { trigger })
                    }
                    Action::ClearShortcuts => shortcut(&handle, &mut link, Command::ClearShortcuts),
                    Action::DisableShortcut => {
                        shortcut(&handle, &mut link, Command::DisableShortcut)
                    }
                    Action::SetSaveSound(enabled) => {
                        write_setting(&handle, &mut link, Command::SetSaveSound { enabled })
                    }
                    Action::SetAutostart(enabled) => {
                        write_setting(&handle, &mut link, Command::SetAutostart { enabled })
                    }
                    Action::ReadUpdateStatus => read_update_status(&handle, &mut link),
                    Action::CheckForUpdates => check_for_updates(&handle),
                    Action::SkipUpdate(version) => {
                        skip_update(&handle, &mut link, version);
                    }
                    Action::SetUpdateSettings { enabled, channel } => write_setting(
                        &handle,
                        &mut link,
                        Command::SetUpdateSettings { enabled, channel },
                    ),
                    Action::ReadSettings => {
                        read_defaults(&handle, &mut link);
                        capabilities(&handle, &mut link);
                    }
                    Action::ChangeRecording(change) => {
                        write_setting(
                            &handle,
                            &mut link,
                            Command::ChangeRecordingDefaults { change },
                        );
                    }
                    Action::ChangeAudioVolume { id, percent } => {
                        write_setting(
                            &handle,
                            &mut link,
                            Command::ChangeRecordingDefaults {
                                change: laqtah_contract::RecordingChange::AudioVolume {
                                    id,
                                    percent,
                                },
                            },
                        );
                    }
                    Action::SetLibrary(root) => {
                        write_setting(&handle, &mut link, Command::SetLibrary { root });
                    }
                    Action::SetStorageLimit(gigabytes) => {
                        write_setting(&handle, &mut link, Command::SetStorageLimit { gigabytes });
                    }
                    Action::SetTrashRetentionDays(days) => {
                        write_setting(&handle, &mut link, Command::SetTrashRetentionDays { days });
                    }
                    Action::LoadClipEdits(clip_id) => {
                        match request(Command::ClipEdits { clip_id }) {
                            Ok(Reply::ClipEdits { clip_id, edits }) => {
                                send(&handle, Update::ClipEdits { clip_id, edits });
                            }
                            Ok(_) => {
                                send(
                                    &handle,
                                    Update::Error("Could not load the clip's trim edits.".into()),
                                );
                            }
                            Err(failure) => fail(&handle, &mut link, failure),
                        }
                    }
                    Action::OpenClip(clip_id) => open_clip(&handle, &mut link, clip_id),
                    Action::PrepareViewerPlayback(clip_id) => {
                        prepare_viewer_playback(&handle, &mut link, clip_id)
                    }
                    Action::PrepareEditorSource(clip_id) => {
                        prepare_editor_source(&handle, &mut link, clip_id)
                    }
                    Action::SetFavorite { clip_id, favorite } => {
                        match request(Command::SetFavorite { clip_id, favorite }) {
                            Ok(Reply::Clips { clips }) => send(&handle, Update::Clips(clips)),
                            Ok(_) => send(
                                &handle,
                                Update::Error("Could not update the clip's favorite state.".into()),
                            ),
                            Err(failure) => fail(&handle, &mut link, failure),
                        }
                    }
                    Action::DeleteClip(clip_id) => match request(Command::DeleteClip { clip_id }) {
                        Ok(Reply::Deleted { clip_id }) => {
                            send(&handle, Update::ClipDeleted { clip_id });
                            clips(&handle, &mut link);
                            library(&handle, &mut link);
                        }
                        Ok(_) => send(&handle, Update::Error("Could not delete the clip.".into())),
                        Err(failure) => fail(&handle, &mut link, failure),
                    },
                    Action::RestoreClip(clip_id) => {
                        match request(Command::RestoreClip { clip_id }) {
                            Ok(Reply::Restored { clip }) => {
                                clips(&handle, &mut link);
                                send(&handle, Update::ClipRestored { clip });
                                library(&handle, &mut link);
                            }
                            Ok(_) => {
                                send(&handle, Update::Error("Could not restore the clip.".into()))
                            }
                            Err(failure) => fail(&handle, &mut link, failure),
                        }
                    }
                    Action::Thumbnail(clip_id) => thumbnail(&handle, &mut link, clip_id),
                    Action::Export(_)
                    | Action::ExportProject { .. }
                    | Action::CancelExport
                    | Action::SaveClipCopy(_)
                    | Action::UpdateClipTrim(_)
                    | Action::OpenFolder(_) => unreachable!(),
                }
                // The meter is a quiet background poll: it must not starve the one-second
                // status check that notices a recording started elsewhere.
                if !quiet_poll {
                    last_status = Instant::now();
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }

        let now = Instant::now();
        if !link.online && now >= link.retry_at && link.ensure(&handle) {
            refresh_all(&handle, &mut link);
            last_status = now;
        } else if link.online && now.duration_since(last_status) >= Duration::from_secs(1) {
            if status(&handle, &mut link) {
                link.desktop_tick = link.desktop_tick.wrapping_add(1);
                if link.desktop_tick.is_multiple_of(5) {
                    desktop(&handle);
                    read_defaults(&handle, &mut link);
                }
            }
            last_status = now;
        }
    }
}

fn send(handle: &AppHandle<State>, update: Update) {
    handle.update_if(move |state, _| state.apply(update));
}

fn read_local_library(handle: &AppHandle<State>) {
    match laqtah_client::local_library::read() {
        Ok(replies) => {
            handle.update(move |state, _| {
                for update in replies.into_iter().filter_map(Update::from_reply) {
                    state.apply(update);
                }
            });
        }
        Err(error) => {
            send(handle, Update::Error(format!("Could not read the local library: {error:#}")))
        }
    }
}

enum Failure {
    Transport(String),
    Command(String),
}

fn request(command: Command) -> Result<Reply, Failure> {
    match lifecycle::send(command) {
        Ok(Reply::Error { message }) => Err(Failure::Command(message)),
        Ok(reply) => Ok(reply),
        Err(error) => Err(Failure::Transport(format!("{error:#}"))),
    }
}

fn fail(handle: &AppHandle<State>, link: &mut Link, failure: Failure) {
    match failure {
        Failure::Transport(message) => {
            send(handle, Update::Error(message.clone()));
            link.lost(handle, &message);
        }
        Failure::Command(message) => send(handle, Update::Error(message)),
    }
}

fn status(handle: &AppHandle<State>, link: &mut Link) -> bool {
    match request(Command::Status) {
        Ok(Reply::Status { state }) => {
            let saved = state.last_saved.as_ref().map(|clip| clip.clip_id.clone());
            let changed = saved.is_some() && saved != link.last_saved;
            link.last_saved = saved;
            send_capture(handle, state);
            if changed {
                // A save from the tray or global shortcut must appear without a manual refresh.
                clips(handle, link);
                library(handle, link);
            }
            true
        }
        Ok(_) => true,
        Err(failure) => {
            fail(handle, link, failure);
            false
        }
    }
}

fn send_capture(handle: &AppHandle<State>, state: CaptureState) {
    send(handle, Update::Capture(state));
}

fn clips(handle: &AppHandle<State>, link: &mut Link) {
    match request(Command::ListClips) {
        Ok(Reply::Clips { clips }) => send(handle, Update::Clips(clips)),
        Ok(_) => {}
        Err(failure) => fail(handle, link, failure),
    }
}

fn library(handle: &AppHandle<State>, link: &mut Link) {
    match request(Command::LibraryRoot) {
        Ok(Reply::Library { root, used_bytes, free_bytes, limit_bytes, trash_retention_days }) => {
            send(
                handle,
                Update::Library(LibraryInfo {
                    root,
                    used_bytes,
                    free_bytes,
                    limit_bytes,
                    trash_retention_days,
                }),
            );
        }
        Ok(_) => {}
        Err(failure) => fail(handle, link, failure),
    }
}

fn capabilities(handle: &AppHandle<State>, link: &mut Link) {
    match request(Command::Capabilities) {
        Ok(Reply::Capabilities { capabilities }) => {
            send(handle, Update::Capabilities(capabilities));
        }
        Ok(_) => {}
        Err(failure) => fail(handle, link, failure),
    }
}

/// One microphone test poll. Its errors are shown inside the meter, not as a toast, because an
/// unavailable microphone is the expected answer on a machine without PipeWire.
fn mic_level(handle: &AppHandle<State>, link: &mut Link, id: String, token: u64) {
    match request(Command::MicLevel { id }) {
        Ok(Reply::MicLevel { level, reason }) => {
            send(handle, Update::MicLevel { token, level, reason });
        }
        Ok(_) => send(
            handle,
            Update::MicLevel {
                token,
                level: 0,
                reason: Some("The recorder sent an unexpected microphone test reply.".into()),
            },
        ),
        Err(Failure::Transport(message)) => {
            send(handle, Update::MicLevel { token, level: 0, reason: Some(message.clone()) });
            link.lost(handle, &message);
        }
        Err(Failure::Command(message)) => {
            send(handle, Update::MicLevel { token, level: 0, reason: Some(message) });
        }
    }
}

/// Whether one `pactl subscribe` line can change the audio source list. A new sink-input is a new
/// application stream; source-outputs and the sinks/sources themselves cover devices and the
/// default output changing underneath the page.
#[allow(dead_code)]
pub(crate) fn audio_event_is_relevant(line: &str) -> bool {
    ["sink-input", "source-output", "on sink ", "on source "]
        .iter()
        .any(|marker| line.contains(marker))
}

/// The coalescing decision for a burst of audio events. The first event goes through at once;
/// the follow-up lines a stream-start produces within [`AUDIO_EVENT_DEBOUNCE`] are folded into it.
#[allow(dead_code)]
pub(crate) fn audio_debounce_allows(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|last| now.saturating_duration_since(last) >= AUDIO_EVENT_DEBOUNCE)
}

/// Watches PipeWire/PulseAudio stream changes so an app that starts playing audio appears in
/// Settings → Audio without waiting for the fallback poll.
///
/// Runs on its own thread. It exits on EOF (pactl stopped) or when the bridge's actions channel
/// is closed, and then reports that events are no longer available so the UI switches to its slow
/// fallback. A missing `pactl` is not an error: the same report selects the fallback immediately.
#[cfg(target_os = "linux")]
fn watch_audio_events(handle: AppHandle<State>, actions: Sender<Action>) {
    let mut child = match ProcessCommand::new("pactl")
        .arg("subscribe")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(_) => {
            send(&handle, Update::AudioWatch { active: false });
            return;
        }
    };
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        send(&handle, Update::AudioWatch { active: false });
        return;
    };
    send(&handle, Update::AudioWatch { active: true });

    let mut last_request = None;
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        if !audio_event_is_relevant(&line) {
            continue;
        }
        let now = Instant::now();
        if !audio_debounce_allows(last_request, now) {
            continue;
        }
        if actions.send(Action::RefreshCapabilities).is_err() {
            break;
        }
        last_request = Some(now);
    }

    let _ = child.kill();
    let _ = child.wait();
    send(&handle, Update::AudioWatch { active: false });
}

fn desktop(handle: &AppHandle<State>) {
    if let Ok(Reply::Desktop { status }) = request(Command::DesktopStatus) {
        send(handle, Update::Desktop(status));
    }
}

fn read_update_status(handle: &AppHandle<State>, link: &mut Link) {
    match request(Command::UpdateStatus) {
        Ok(Reply::UpdateStatus { status }) => send(handle, Update::UpdateStatus(status)),
        Ok(_) => {}
        Err(failure) => fail(handle, link, failure),
    }
}

fn skip_update(handle: &AppHandle<State>, link: &mut Link, version: String) {
    match request(Command::SkipUpdate { version }) {
        Ok(Reply::UpdateStatus { status }) => send(handle, Update::UpdateStatus(status)),
        Ok(_) => send(handle, Update::Error("Unexpected update reply.".into())),
        Err(failure) => fail(handle, link, failure),
    }
}

/// A feed request can wait on the network, so it must not stall status polling. The controller
/// remains free to record and save while this thread waits for the reply.
fn check_for_updates(handle: &AppHandle<State>) {
    let worker_handle = handle.clone();
    let result = std::thread::Builder::new().name("update-check".into()).spawn(move || {
        let result = match request(Command::CheckForUpdates) {
            Ok(Reply::UpdateStatus { status }) => Ok(status),
            Ok(Reply::Error { message }) => Err(message),
            Ok(_) => Err("Unexpected reply while checking for updates.".into()),
            Err(Failure::Command(message) | Failure::Transport(message)) => Err(message),
        };
        send(&worker_handle, Update::UpdateChecked(result));
    });
    if let Err(error) = result {
        send(handle, Update::UpdateChecked(Err(format!("Could not check for updates: {error}"))));
    }
}

fn refresh_library(handle: &AppHandle<State>, link: &mut Link) {
    if status(handle, link) {
        clips(handle, link);
        library(handle, link);
    }
}

fn refresh_all(handle: &AppHandle<State>, link: &mut Link) {
    refresh_library(handle, link);
    read_defaults(handle, link);
    capabilities(handle, link);
    desktop(handle);
}

fn read_defaults(handle: &AppHandle<State>, link: &mut Link) {
    match request(Command::GetRecordingDefaults) {
        Ok(Reply::RecordingDefaults { defaults }) => send(handle, Update::Defaults(defaults)),
        Ok(_) => {
            send(handle, Update::DefaultsUnavailable("Could not read recording settings.".into()))
        }
        Err(Failure::Command(message)) => {
            let message = if message.contains("unknown variant `get_recording_defaults`") {
                "An older recorder is running. Save any replay you want to keep, then choose Quit Laqtah and reopen the app to edit recording settings.".into()
            } else {
                message
            };
            send(handle, Update::DefaultsUnavailable(message));
        }
        Err(Failure::Transport(message)) => link.lost(handle, &message),
    }
}

fn write_setting(handle: &AppHandle<State>, link: &mut Link, command: Command) {
    let refresh_clips = matches!(&command, Command::SetLibrary { .. });
    let update_settings = matches!(&command, Command::SetUpdateSettings { .. });
    let saved = match request(command) {
        Ok(Reply::RecordingDefaults { defaults }) => {
            send(handle, Update::Defaults(defaults));
            true
        }
        Ok(Reply::Library { root, used_bytes, free_bytes, limit_bytes, trash_retention_days }) => {
            send(
                handle,
                Update::Library(LibraryInfo {
                    root,
                    used_bytes,
                    free_bytes,
                    limit_bytes,
                    trash_retention_days,
                }),
            );
            if refresh_clips {
                clips(handle, link);
            }
            true
        }
        Ok(Reply::Desktop { status }) => {
            send(handle, Update::Desktop(status));
            true
        }
        Ok(Reply::UpdateStatus { status }) => {
            if update_settings {
                send(handle, Update::UpdateSettingsSaved(status));
            } else {
                send(handle, Update::UpdateStatus(status));
            }
            true
        }
        Ok(_) => {
            send(handle, Update::Error("Unexpected response while saving settings.".into()));
            false
        }
        Err(failure) => {
            fail(handle, link, failure);
            false
        }
    };
    handle.update(move |state, tx| {
        let toast_until = saved.then(|| tx.clock() + 3.0);
        if let Some(until) = toast_until {
            tx.wake_at(until);
        }
        state.apply(Update::SettingsFinished { toast_until });
    });
}

fn start_with_picker(handle: &AppHandle<State>, link: &mut Link) {
    match request(Command::GetRecordingDefaults) {
        Ok(Reply::RecordingDefaults { defaults }) if defaults.capture.target_id == "portal" => {
            let mut settings = defaults.capture;
            settings.restore_portal_session = false;
            start(handle, link, Command::StartCapture { settings });
        }
        Ok(Reply::RecordingDefaults { defaults }) => {
            send(handle, Update::Defaults(defaults));
            send(
                handle,
                Update::Error(
                    "The capture target changed. Choose your target and try again.".into(),
                ),
            );
        }
        Ok(_) => send(handle, Update::Error("Could not read the capture target.".into())),
        Err(failure) => fail(handle, link, failure),
    }
}

fn start(handle: &AppHandle<State>, link: &mut Link, command: Command) {
    match request(command) {
        Ok(Reply::Started { state }) => send_capture(handle, state),
        Ok(Reply::Error { message }) => send(handle, Update::Error(message)),
        Ok(_) => {
            let _ = status(handle, link);
        }
        Err(failure) => fail(handle, link, failure),
    }
}

fn stop(handle: &AppHandle<State>, link: &mut Link) {
    match request(Command::StopCapture) {
        Ok(Reply::SessionSaved { result }) => {
            link.last_saved = Some(result.clip_id.clone());
            send(handle, Update::Saved(result));
            let _ = status(handle, link);
            clips(handle, link);
            library(handle, link);
        }
        Ok(_) => {
            send(handle, Update::Notice("Recording stopped.".into()));
            let _ = status(handle, link);
        }
        Err(failure) => fail(handle, link, failure),
    }
}

fn save(handle: &AppHandle<State>, link: &mut Link, seconds: Option<u64>) {
    let save_request = save_request(seconds);
    match request(Command::SaveClip { request: save_request }) {
        Ok(Reply::Saved { result }) => {
            link.last_saved = Some(result.clip_id.clone());
            send(handle, Update::Saved(result));
            let _ = status(handle, link);
            clips(handle, link);
            library(handle, link);
        }
        Ok(Reply::Error { message }) => send(handle, Update::Error(message)),
        Ok(_) => {}
        Err(failure) => fail(handle, link, failure),
    }
}

fn shortcut(handle: &AppHandle<State>, link: &mut Link, command: Command) {
    match request(command) {
        Ok(Reply::Desktop { status }) => send(handle, Update::Desktop(status)),
        Ok(_) => send(handle, Update::Error("Unexpected shortcut setup reply.".into())),
        Err(failure) => fail(handle, link, failure),
    }
}

/// Replaces the key in one row. The controller binds whole lists, so removing first keeps the
/// trigger uniqueness rule honest even while the new key is being checked.
fn rebind_shortcut(
    handle: &AppHandle<State>,
    link: &mut Link,
    previous_trigger: String,
    preferred_trigger: String,
    seconds: Option<u32>,
) {
    match request(Command::RemoveShortcut { trigger: previous_trigger }) {
        Ok(Reply::Desktop { status }) => send(handle, Update::Desktop(status)),
        Ok(_) => {
            send(handle, Update::Error("Unexpected shortcut update reply.".into()));
            return;
        }
        Err(failure) => {
            fail(handle, link, failure);
            return;
        }
    }
    shortcut(handle, link, Command::BindShortcut { preferred_trigger, seconds });
}

fn request_id() -> String {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("ui-{}-{nanos}", std::process::id())
}

/// Builds the request the UI sends: the persisted save length is carried in
/// `SaveRequest.seconds`, so the controller and the global shortcut agree on the clip length.
pub(crate) fn save_request(seconds: Option<u64>) -> SaveRequest {
    SaveRequest { request_id: request_id(), seconds }
}

/// Asks the controller for a still of a clip. The controller makes it once and caches it.
fn thumbnail(handle: &AppHandle<State>, link: &mut Link, clip_id: String) {
    match request(Command::Thumbnail { clip_id }) {
        Ok(Reply::Thumbnail { clip_id, path }) => {
            send(handle, Update::Thumbnail { clip_id, path });
        }
        Ok(_) => {}
        Err(failure) => fail(handle, link, failure),
    }
}

/// The controller owns the export job. Wait for it separately so recorder commands and
/// status continue to flow through the bridge during an encode.
fn export(handle: &AppHandle<State>, edits: EditModel) {
    let worker_handle = handle.clone();
    if let Err(error) = std::thread::Builder::new().name("export-reply".into()).spawn(move || {
        let result = match request(Command::ExportClip { edits }) {
            Ok(Reply::Exported { path, duration_seconds }) => Ok((path, duration_seconds)),
            Ok(_) => Err("Unexpected reply to export.".into()),
            Err(Failure::Command(message) | Failure::Transport(message)) => Err(message),
        };
        send(&worker_handle, Update::ExportFinished(result));
    }) {
        send(handle, Update::ExportFinished(Err(format!("Could not start the export: {error}"))));
    }
}

/// Exports an edited clip with options, polling the controller job for progress. The reply
/// arrives on a worker thread so the bridge keeps forwarding recorder status meanwhile.
fn export_project(handle: &AppHandle<State>, edits: EditModel, options: ExportOptions) {
    let done = Arc::new(AtomicBool::new(false));
    let poll_done = Arc::clone(&done);
    let poll_handle = handle.clone();
    let _ = std::thread::Builder::new().name("export-project-progress".into()).spawn(move || {
        let mut last = -1.0_f64;
        while !poll_done.load(Ordering::Relaxed) {
            if let Ok(Reply::Job { status }) = request(Command::JobStatus)
                && status.running
            {
                let progress = status.progress.clamp(0.0, 1.0);
                if (progress - last).abs() >= 0.01 {
                    last = progress;
                    send(&poll_handle, Update::ExportProgress(progress));
                }
            }
            std::thread::sleep(Duration::from_millis(80));
        }
    });
    let worker_done = Arc::clone(&done);
    let worker_handle = handle.clone();
    if let Err(error) =
        std::thread::Builder::new().name("export-project-reply".into()).spawn(move || {
            let result = match request(Command::ExportProject { edits, options }) {
                Ok(Reply::ClipCreated { clip }) => Ok(ExportOutcome::Clip(clip)),
                Ok(Reply::Exported { path, duration_seconds }) => {
                    Ok(ExportOutcome::File { path, duration_seconds })
                }
                Ok(_) => Err("Unexpected reply to export.".into()),
                Err(Failure::Command(message) | Failure::Transport(message)) => Err(message),
            };
            worker_done.store(true, Ordering::Relaxed);
            send(&worker_handle, Update::ExportProjectFinished(result));
        })
    {
        done.store(true, Ordering::Relaxed);
        send(
            handle,
            Update::ExportProjectFinished(Err(format!("Could not start the export: {error}"))),
        );
    }
}

#[derive(Clone, Copy)]
enum ClipJob {
    Update,
    Copy,
}

/// Runs a controller clip encode without blocking the bridge loop. The worker polls job progress
/// and hands the finished clip back to the UI thread.
fn clip_job(handle: &AppHandle<State>, job: ClipJob, command: Command) {
    let done = Arc::new(AtomicBool::new(false));
    let poll_done = Arc::clone(&done);
    let poll_handle = handle.clone();
    let _ = std::thread::Builder::new().name("clip-job-progress".into()).spawn(move || {
        let mut last = -1.0_f64;
        while !poll_done.load(Ordering::Relaxed) {
            if let Ok(Reply::Job { status }) = request(Command::JobStatus)
                && status.running
            {
                let progress = status.progress.clamp(0.0, 1.0);
                if (progress - last).abs() >= 0.01 {
                    last = progress;
                    match job {
                        ClipJob::Update => send(&poll_handle, Update::ClipUpdateProgress(progress)),
                        ClipJob::Copy => send(&poll_handle, Update::ClipCopyProgress(progress)),
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(80));
        }
    });
    let worker_done = Arc::clone(&done);
    let worker_handle = handle.clone();
    let spawned = std::thread::Builder::new().name("clip-job-reply".into()).spawn(move || {
        let result = match request(command) {
            Ok(Reply::ClipCreated { clip }) | Ok(Reply::ClipUpdated { clip }) => Ok(clip),
            Ok(_) => Err("Unexpected reply while saving the clip.".into()),
            Err(Failure::Command(message) | Failure::Transport(message)) => Err(message),
        };
        worker_done.store(true, Ordering::Relaxed);
        worker_handle.update(move |state, tx| {
            let toast_until = Some(tx.clock() + 3.0);
            if let Some(until) = toast_until {
                tx.wake_at(until);
            }
            let update = match job {
                ClipJob::Update => Update::ClipUpdateFinished { result, toast_until },
                ClipJob::Copy => Update::ClipCopyFinished { result, toast_until },
            };
            state.apply(update);
        });
    });
    if spawned.is_err() {
        done.store(true, Ordering::Relaxed);
        handle.update(move |state, tx| {
            let toast_until = Some(tx.clock() + 3.0);
            if let Some(until) = toast_until {
                tx.wake_at(until);
            }
            let result = Err(match job {
                ClipJob::Update => "Could not start updating the clip.".to_string(),
                ClipJob::Copy => "Could not start creating the new clip.".to_string(),
            });
            let update = match job {
                ClipJob::Update => Update::ClipUpdateFinished { result, toast_until },
                ClipJob::Copy => Update::ClipCopyFinished { result, toast_until },
            };
            state.apply(update);
        });
    }
}

fn open_folder(handle: &AppHandle<State>, path: std::path::PathBuf) {
    let worker_handle = handle.clone();
    if let Err(error) =
        std::thread::Builder::new().name("open-clip-folder".into()).spawn(move || {
            match std::process::Command::new("xdg-open").arg(path).status() {
                Ok(status) if status.success() => {}
                Ok(status) => send(
                    &worker_handle,
                    Update::Error(format!("Could not open the clip folder ({status}).")),
                ),
                Err(error) => send(
                    &worker_handle,
                    Update::Error(format!("Could not open the clip folder: {error}")),
                ),
            }
        })
    {
        send(handle, Update::Error(format!("Could not open the clip folder: {error}")));
    }
}

/// Asks the controller to prepare a clip for the editor: its tracks, waveforms and metadata.
/// Runs on a worker so the bridge keeps forwarding recorder status while audio extracts.
fn open_clip(handle: &AppHandle<State>, _link: &mut Link, clip_id: String) {
    let worker_handle = handle.clone();
    let worker_clip_id = clip_id.clone();
    if std::thread::Builder::new()
        .name("open-clip-media".into())
        .spawn(move || {
            let message = match request(Command::OpenClip { clip_id: worker_clip_id.clone() }) {
                Ok(Reply::ClipPrepared { clip }) => {
                    send(&worker_handle, Update::Prepared(clip));
                    return;
                }
                Ok(_) => "Unexpected reply while opening the clip.".into(),
                Err(Failure::Command(message) | Failure::Transport(message)) => message,
            };
            send(&worker_handle, Update::PrepareFailed { clip_id: worker_clip_id, message });
        })
        .is_err()
    {
        send(
            handle,
            Update::PrepareFailed { clip_id, message: "Could not start the media worker.".into() },
        );
    }
}

/// Prepares an extra library clip so the editor preview can decode, mix and draw its waveform.
fn prepare_editor_source(handle: &AppHandle<State>, _link: &mut Link, clip_id: String) {
    let worker_handle = handle.clone();
    let worker_clip_id = clip_id.clone();
    if std::thread::Builder::new()
        .name("editor-source-media".into())
        .spawn(move || {
            let message =
                match request(Command::PrepareEditorSource { clip_id: worker_clip_id.clone() }) {
                    Ok(Reply::ClipPrepared { clip }) => {
                        send(&worker_handle, Update::EditorSourcePrepared(clip));
                        return;
                    }
                    Ok(_) => "Unexpected reply while preparing a source clip.".into(),
                    Err(Failure::Command(message) | Failure::Transport(message)) => message,
                };
            send(&worker_handle, Update::EditorSourceFailed { clip_id: worker_clip_id, message });
        })
        .is_err()
    {
        send(
            handle,
            Update::EditorSourceFailed {
                clip_id,
                message: "Could not start the media worker.".into(),
            },
        );
    }
}

/// Asks the controller for the viewer's saved audio tracks without editor waveforms.
fn prepare_viewer_playback(handle: &AppHandle<State>, _link: &mut Link, clip_id: String) {
    let worker_handle = handle.clone();
    let worker_clip_id = clip_id.clone();
    if std::thread::Builder::new()
        .name("viewer-tracks-media".into())
        .spawn(move || {
            let message =
                match request(Command::PrepareClipPlayback { clip_id: worker_clip_id.clone() }) {
                    Ok(Reply::ClipPlayback { clip }) => {
                        send(&worker_handle, Update::ViewerPrepared(clip));
                        return;
                    }
                    Ok(_) => "Unexpected reply while preparing playback.".into(),
                    Err(Failure::Command(message) | Failure::Transport(message)) => message,
                };
            send(&worker_handle, Update::ViewerPrepareFailed { clip_id: worker_clip_id, message });
        })
        .is_err()
    {
        send(
            handle,
            Update::ViewerPrepareFailed {
                clip_id,
                message: "Could not start the media worker.".into(),
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_save_request_carries_the_chosen_clip_length() {
        let request = save_request(Some(30));
        assert_eq!(request.seconds, Some(30));
        assert!(!request.request_id.is_empty());
        assert_eq!(save_request(None).seconds, None);
    }
}
