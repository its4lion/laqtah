//! Bounded private controller API. Media jobs never hold the recorder queue.
mod engine;
mod update;
use anyhow::{Context, Result, bail};
use laqtah_capabilities as capabilities;
use laqtah_contract::*;
use laqtah_media::editor;
use laqtah_media::library::{self, Library};
#[cfg(unix)]
use std::fs::OpenOptions;
#[cfg(unix)]
use std::os::unix::{
    fs::{OpenOptionsExt, PermissionsExt},
    net::{UnixListener, UnixStream},
};
#[cfg(windows)]
use std::os::windows::io::{FromRawHandle, IntoRawHandle};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, SyncSender},
    },
    time::Duration,
};
#[cfg(windows)]
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HLOCAL, LocalFree,
};
#[cfg(windows)]
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
#[cfg(windows)]
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
#[cfg(windows)]
use windows::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
#[cfg(windows)]
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_NOWAIT, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, SetNamedPipeHandleState,
};
#[cfg(windows)]
use windows::Win32::System::Threading::CreateMutexW;
#[cfg(windows)]
use windows::core::{PCWSTR, w};

/// A DACL that grants the pipe to its owner only.
///
/// Windows' default named-pipe descriptor can admit other local users. These pipes carry
/// capture audio, controller commands and window activation, so access is narrowed to the user
/// that created the process.
#[cfg(windows)]
struct PipeSecurity {
    descriptor: PSECURITY_DESCRIPTOR,
    attributes: SECURITY_ATTRIBUTES,
}

#[cfg(windows)]
impl PipeSecurity {
    fn new() -> Result<Self> {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                w!("D:(A;;GA;;;OW)"),
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )
        }
        .context("Could not build the private named-pipe security descriptor")?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        Ok(Self { descriptor, attributes })
    }
}

#[cfg(windows)]
impl Drop for PipeSecurity {
    fn drop(&mut self) {
        if !self.descriptor.is_invalid() {
            let _ = unsafe { LocalFree(Some(HLOCAL(self.descriptor.0))) };
        }
    }
}

pub fn default_socket_path() -> Result<PathBuf> {
    laqtah_client::default_socket_path()
}

/// How long a media call waits for a busy media slot before giving up.
///
/// Two near-simultaneous media requests are the normal motion of the interface:
/// hovering a tile fetches its stills while its opening prepare is already in
/// flight. The second waits this long for the slot instead of surfacing an
/// error the user cannot act on.
const MEDIA_WAIT: Duration = Duration::from_secs(3);

/// How long a recorder command waits for its reply. It is derived from the engine's
/// detached-save watchdog (which already sits above GSR's 240 s save timeout) so that the
/// engine's specific timeout reaches the caller first.
const COMMAND_WAIT: Duration = Duration::from_secs(engine::SAVE_WATCHDOG.as_secs() + 30);

/// The engine accepts or refuses a save as soon as it dequeues it; only the file work is
/// detached. A save that is still waiting to be dequeued this long has a wedged recorder.
const SAVE_ACCEPT_WAIT: Duration = Duration::from_secs(10);

/// Takes the media slot, polling briefly while another job finishes. When the
/// window runs out the given message surfaces instead of a silent busy.
fn wait_for_media_slot<'media>(
    lock: &'media Mutex<()>,
    wait: Duration,
    give_up: &'static str,
) -> Result<std::sync::MutexGuard<'media, ()>> {
    let deadline = std::time::Instant::now() + wait;
    loop {
        // A poisoned slot from a panicked job counts as busy too.
        if let Ok(guard) = lock.try_lock() {
            return Ok(guard);
        }
        if std::time::Instant::now() >= deadline {
            bail!("{give_up}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
/// Sleeps for `duration`, waking promptly when a background worker is asked to stop.
fn wait_background(stop: &AtomicBool, duration: Duration) -> bool {
    let deadline = std::time::Instant::now() + duration;
    while std::time::Instant::now() < deadline {
        if stop.load(Ordering::SeqCst) {
            return false;
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        std::thread::sleep(remaining.min(Duration::from_secs(1)));
    }
    !stop.load(Ordering::SeqCst)
}

/// Resolves the primary recording followed by every extra source referenced by `model`.
fn timeline_export_inputs(
    library: &Library,
    primary: &Path,
    model: &EditModel,
) -> Result<Vec<PathBuf>> {
    let mut inputs = vec![primary.to_path_buf()];
    for source_id in &model.sources {
        let path = library.find(source_id).or_else(|error| {
            let path = PathBuf::from(source_id);
            if path.is_absolute() && path.is_file() { Ok(path) } else { Err(error) }
        })?;
        inputs.push(path);
    }
    Ok(inputs)
}

pub struct Controller {
    engine: SyncSender<engine::Request>,
    state: Arc<Mutex<CaptureState>>,
    library: Mutex<Library>,
    clients: AtomicUsize,
    busy: Arc<AtomicBool>,
    /// True from an accepted detached save until its worker has really exited. The engine
    /// refuses Stop while this is set, so GSR is never torn down mid-save.
    save_active: Arc<AtomicBool>,
    quitting: AtomicBool,
    shutdown_complete: AtomicBool,
    admission: Mutex<()>,
    shutdown_lock: Mutex<()>,
    engine_worker: Mutex<Option<std::thread::JoinHandle<()>>>,
    ui_launch: Mutex<()>,
    ui_children: Mutex<Vec<std::process::Child>>,
    background_stop: Arc<AtomicBool>,
    background_workers: Mutex<Vec<std::thread::JoinHandle<()>>>,
    feedback: crate::desktop::Feedback,
    job: Arc<Mutex<JobStatus>>,
    cancel: Arc<AtomicBool>,
    media_lock: Mutex<()>,
    desktop: Arc<Mutex<DesktopStatus>>,
    shortcut: Mutex<Option<crate::desktop::Shortcut>>,
    shortcut_generation: AtomicU64,
    shortcut_cancel: Mutex<Option<Arc<AtomicBool>>>,
    /// The game the compositor reports right now, shared with the detection thread.
    detect: laqtah_detect::Shared,
    /// The short-lived microphone test meter used by Settings → Audio.
    mic_meter: crate::mic_meter::MicMeter,
    /// Set while a capture start is queued/running or a capture owns the microphone, so a
    /// concurrent settings poll cannot reopen the test child.
    mic_test_suspended: AtomicBool,
    /// The last notify-only update check result.
    update: Mutex<update::Cache>,
    /// Serializes manual and automatic update checks.
    update_check: Mutex<()>,
}
impl Controller {
    pub fn new(root: PathBuf) -> Result<Self> {
        let saved = laqtah_storage::state::load().capture;
        let saved_mode = saved.as_ref().map(|settings| settings.mode).unwrap_or_default();
        let state = Arc::new(Mutex::new(CaptureState {
            status: CaptureStatus::Stopped,
            mode: saved_mode,
            settings: saved,
            buffer_seconds: 300,
            available_seconds_estimate: 0,
            started_at_unix: None,
            last_saved: None,
            error: None,
            detected_game: None,
        }));
        let (tx, rx) = mpsc::sync_channel(4);
        let library = Library::new(root);
        library.ensure_root()?;
        let busy = Arc::new(AtomicBool::new(false));
        let save_active = Arc::new(AtomicBool::new(false));
        let worker_state = state.clone();
        let worker_library = library.clone();
        let worker_busy = busy.clone();
        let worker_save_active = save_active.clone();
        let engine_worker =
            std::thread::Builder::new().name("recorder".into()).spawn(move || {
                engine::run(rx, worker_state, worker_library, worker_busy, worker_save_active)
            })?;
        // The compositor reports the active window; undetected games are not an error.
        let detect: laqtah_detect::Shared = Arc::new(Mutex::new(None));
        let stored_shortcuts =
            laqtah_storage::shortcuts::StoredShortcuts::load().unwrap_or_default();
        let stored_settings = laqtah_storage::settings::StoredSettings::load();
        let trash_retention_days = stored_settings
            .as_ref()
            .map_or(DEFAULT_TRASH_RETENTION_DAYS, |settings| settings.trash_retention_days);
        let _ = library
            .purge_expired_trash(trash_retention_days, laqtah_media::library::unix_seconds());
        let save_sound = stored_settings.as_ref().is_none_or(|settings| settings.save_sound);
        // An enabled preference is applied again on every start. A failed write is reported in
        // the desktop status and never keeps the recorder from running.
        let autostart_preference =
            stored_settings.as_ref().is_some_and(|settings| settings.autostart);
        let mut autostart = false;
        let mut autostart_error = None;
        if autostart_preference && std::env::var_os("LAQTAH_TEST_MODE").is_none() {
            match crate::desktop::set_autostart(true) {
                Ok(()) => autostart = true,
                Err(error) => {
                    let message = format!(
                        "Start at login is on, but the autostart entry could not be written: {error:#}. Turn Start at login off and on to retry."
                    );
                    eprintln!("{message}");
                    autostart_error = Some(message);
                }
            }
        }
        let mut desktop = DesktopStatus {
            shortcut_disabled: stored_shortcuts.disabled,
            save_sound,
            autostart,
            autostart_error,
            ..Default::default()
        };
        desktop.set_shortcuts(stored_shortcuts.active());
        Ok(Self {
            engine: tx,
            state,
            library: Mutex::new(library),
            clients: AtomicUsize::new(0),
            busy,
            save_active,
            quitting: AtomicBool::new(false),
            shutdown_complete: AtomicBool::new(false),
            admission: Mutex::new(()),
            shutdown_lock: Mutex::new(()),
            engine_worker: Mutex::new(Some(engine_worker)),
            ui_launch: Mutex::new(()),
            ui_children: Mutex::new(Vec::new()),
            background_stop: Arc::new(AtomicBool::new(false)),
            background_workers: Mutex::new(Vec::new()),
            feedback: crate::desktop::Feedback::new(),
            job: Arc::new(Mutex::new(JobStatus::default())),
            cancel: Arc::new(AtomicBool::new(false)),
            media_lock: Mutex::new(()),
            desktop: Arc::new(Mutex::new(desktop)),
            shortcut: Mutex::new(None),
            shortcut_generation: AtomicU64::new(0),
            shortcut_cancel: Mutex::new(None),
            detect,
            mic_meter: crate::mic_meter::MicMeter::new(),
            mic_test_suspended: AtomicBool::new(false),
            update: Mutex::new(update::Cache::default()),
            update_check: Mutex::new(()),
        })
    }
    pub fn run(self: Arc<Self>, socket: &Path) -> Result<()> {
        #[cfg(unix)]
        {
            self.run_unix(socket)
        }
        #[cfg(windows)]
        {
            self.run_windows(socket)
        }
    }

    #[cfg(unix)]
    fn run_unix(self: Arc<Self>, socket: &Path) -> Result<()> {
        let parent = socket.parent().context("Missing runtime folder")?;
        laqtah_storage::config::Paths::create_private_dir(parent)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(parent.join("controller.lock"))?;
        use std::os::fd::AsRawFd;
        // SAFETY: flock receives a live owned descriptor and does not retain a pointer.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            bail!("The recorder is already running");
        }
        if socket.exists() {
            if UnixStream::connect(socket).is_ok() {
                bail!("Recorder already listening");
            }
            std::fs::remove_file(socket)?;
        }
        let listener = UnixListener::bind(socket)?;
        std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        self.start_background()?;
        while !self.shutdown_complete.load(Ordering::SeqCst) {
            self.reap_ui_children();
            match listener.accept() {
                Ok((stream, _)) => {
                    if self.clients.fetch_add(1, Ordering::SeqCst) >= 16 {
                        self.clients.fetch_sub(1, Ordering::SeqCst);
                        continue;
                    }
                    let this = self.clone();
                    std::thread::spawn(move || {
                        let _ = this.serve_unix(stream);
                        this.clients.fetch_sub(1, Ordering::SeqCst);
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                Err(e) => return Err(e.into()),
            }
        }
        // Finish command replies before process exit. No more clients are admitted.
        while self.clients.load(Ordering::SeqCst) != 0 {
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = std::fs::remove_file(socket);
        Ok(())
    }

    /// Windows owns the controller single instance with a named mutex and serves the same JSON
    /// protocol over a named pipe. The pipe is one connection at a time; clients are short-lived.
    #[cfg(windows)]
    fn run_windows(self: Arc<Self>, socket: &Path) -> Result<()> {
        let mutex_name = wide("Local\\Laqtah.Controller");
        let mutex = unsafe { CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr())) }
            .context("Could not create the controller single-instance mutex")?;
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            let _ = unsafe { CloseHandle(mutex) };
            bail!("The recorder is already running");
        }
        let pipe_name = wide(&socket.to_string_lossy());
        let security = match PipeSecurity::new() {
            Ok(security) => security,
            Err(error) => {
                let _ = unsafe { CloseHandle(mutex) };
                return Err(error);
            }
        };
        let pipe = unsafe {
            CreateNamedPipeW(
                PCWSTR(pipe_name.as_ptr()),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                64 * 1024,
                64 * 1024,
                0,
                Some(&security.attributes),
            )
        };
        if pipe.is_invalid() {
            let _ = unsafe { CloseHandle(mutex) };
            bail!(
                "Could not create the controller named pipe: {}",
                windows::core::Error::from_thread()
            );
        }
        self.start_background()?;
        while !self.shutdown_complete.load(Ordering::SeqCst) {
            self.reap_ui_children();
            match unsafe { ConnectNamedPipe(pipe, None) } {
                Ok(()) => {}
                Err(error) => {
                    let code = error.code().0 as u32 & 0xffff;
                    if code == windows::Win32::Foundation::ERROR_PIPE_LISTENING.0 {
                        std::thread::sleep(Duration::from_millis(20));
                        continue;
                    }
                    if code != windows::Win32::Foundation::ERROR_PIPE_CONNECTED.0 {
                        let _ = unsafe { CloseHandle(pipe) };
                        let _ = unsafe { CloseHandle(mutex) };
                        return Err(error).context("Controller named pipe failed");
                    }
                }
            }
            let blocking = PIPE_READMODE_BYTE | PIPE_WAIT;
            let _ = unsafe { SetNamedPipeHandleState(pipe, Some(&blocking), None, None) };
            let file = unsafe { std::fs::File::from_raw_handle(pipe.0) };
            let result = self.serve_pipe(file.try_clone()?);
            let _ = result;
            let raw = file.into_raw_handle();
            let _ = unsafe { DisconnectNamedPipe(HANDLE(raw)) };
        }
        while self.clients.load(Ordering::SeqCst) != 0 {
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = unsafe { CloseHandle(pipe) };
        let _ = unsafe { CloseHandle(mutex) };
        Ok(())
    }

    /// Starts notifications, tray, detection, shortcut restoration and autoplay once.
    fn start_background(self: &Arc<Self>) -> Result<()> {
        if std::env::var_os("LAQTAH_TEST_MODE").is_some() {
            return Ok(());
        }
        self.feedback.start(Arc::downgrade(self), self.desktop.clone())?;
        self.start_update_worker()?;
        let tray = crate::desktop::tray(
            Arc::downgrade(self),
            self.desktop.clone(),
            self.background_stop.clone(),
        );
        let detect = self.detect.clone();
        let stop = self.background_stop.clone();
        let detector = std::thread::Builder::new()
            .name("detect".into())
            .spawn(move || laqtah_detect::serve(detect, stop))?;
        self.background_workers
            .lock()
            .map_err(|_| anyhow::anyhow!("Desktop unavailable"))?
            .extend([tray, detector]);
        let (shortcut_disabled, saved_shortcuts) = {
            let status = self.desktop.lock().map_err(|_| anyhow::anyhow!("Desktop unavailable"))?;
            (status.shortcut_disabled, status.shortcut_list())
        };
        if !shortcut_disabled && !saved_shortcuts.is_empty() {
            self.begin_shortcut(false, saved_shortcuts)?;
        }
        let resume = laqtah_storage::state::load().resume;
        // A full session records until the person presses Stop; it is never restored behind
        // their back. Portal sources must also be chosen in the desktop dialog for this session.
        if resume && self.configured_settings().is_ok_and(|settings| can_auto_resume(&settings)) {
            let this = self.clone();
            std::thread::spawn(move || {
                if let Reply::Error { message } = this.handle(Command::StartConfiguredCapture) {
                    eprintln!("Recording was not restored: {message}");
                }
            });
        }
        let autoplay = Arc::clone(self);
        let watcher = std::thread::Builder::new()
            .name("auto-record".into())
            .spawn(move || autoplay.watch_auto_record())?;
        self.background_workers
            .lock()
            .map_err(|_| anyhow::anyhow!("Desktop unavailable"))?
            .push(watcher);
        self.start_trash_purge_worker()?;
        Ok(())
    }

    fn start_trash_purge_worker(self: &Arc<Self>) -> Result<()> {
        let this = Arc::clone(self);
        let stop = self.background_stop.clone();
        let worker = std::thread::Builder::new().name("trash-purge".into()).spawn(move || {
            const SWEEP_INTERVAL: Duration = Duration::from_secs(60 * 60);
            while wait_background(&stop, SWEEP_INTERVAL) {
                if this.is_quitting() {
                    continue;
                }
                if let Err(error) = this.purge_trash_now() {
                    eprintln!("Automatic trash cleanup failed: {error:#}");
                }
            }
        })?;
        self.background_workers
            .lock()
            .map_err(|_| anyhow::anyhow!("Trash worker unavailable"))?
            .push(worker);
        Ok(())
    }

    fn purge_trash_now(&self) -> Result<usize> {
        let days = Self::trash_retention_days();
        if days == 0 {
            return Ok(0);
        }
        let _guard =
            self.begin_media(MEDIA_WAIT, "Wait for the media job before cleaning trash")?;
        let library = self.library()?;
        Ok(library.purge_expired_trash(days, laqtah_media::library::unix_seconds()))
    }

    #[cfg(unix)]
    fn serve_unix(self: &Arc<Self>, mut stream: UnixStream) -> Result<()> {
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        let mut reader = BufReader::new(stream.try_clone()?);
        self.serve_reader_writer(&mut reader, &mut stream)
    }

    #[cfg(windows)]
    fn serve_pipe(self: &Arc<Self>, mut pipe: std::fs::File) -> Result<()> {
        let mut reader = BufReader::new(pipe.try_clone()?);
        self.serve_reader_writer(&mut reader, &mut pipe)
    }

    fn serve_reader_writer<R: BufRead, W: Write>(
        self: &Arc<Self>,
        reader: &mut R,
        stream: &mut W,
    ) -> Result<()> {
        let mut line = String::new();
        reader.by_ref().take((MAX_IPC_LINE_BYTES + 1) as u64).read_line(&mut line)?;
        let reply = if line.len() > MAX_IPC_LINE_BYTES || !line.ends_with('\n') {
            Reply::Error { message: "Request is too large or incomplete".into() }
        } else {
            match serde_json::from_str::<serde_json::Value>(&line) {
                Ok(value)
                    if value.get("contract_version").and_then(|v| v.as_u64())
                        == Some(CONTRACT_VERSION as u64) =>
                {
                    match serde_json::from_value::<Command>(value) {
                        Ok(cmd) => self.handle(cmd),
                        Err(e) => Reply::Error { message: format!("Invalid request: {e}") },
                    }
                }
                Ok(_) => Reply::Error {
                    message:
                        "Controller/client versions differ. Quit the old recorder and reopen Laqtah."
                            .into(),
                },
                Err(e) => Reply::Error { message: format!("Invalid JSON: {e}") },
            }
        };
        let mut value = serde_json::to_value(&reply)?;
        value["contract_version"] = serde_json::json!(CONTRACT_VERSION);
        serde_json::to_writer(&mut *stream, &value)?;
        stream.write_all(b"\n")?;
        Ok(())
    }
    pub fn handle(self: &Arc<Self>, command: Command) -> Reply {
        if self.is_quitting()
            && !matches!(
                &command,
                Command::Status | Command::DesktopStatus | Command::JobStatus | Command::Shutdown
            )
        {
            return Reply::Error { message: "Laqtah is quitting; no new work was started".into() };
        }
        let reports_failure = matches!(
            &command,
            Command::StartCapture { .. }
                | Command::StartConfiguredCapture
                | Command::StopCapture
                | Command::SaveClip { .. }
                | Command::ExportClip { .. }
                | Command::ExportProject { .. }
                | Command::SaveClipCopy { .. }
                | Command::UpdateClipTrim { .. }
                | Command::ExportMontage { .. }
                | Command::Shutdown
        );
        // A failed replay save gets the failure tone. Stopping a full session is also a save:
        // the engine writes and files that file when the stop is accepted.
        let save_failure_is_audible = match &command {
            Command::SaveClip { .. } => true,
            Command::StopCapture => self.state.lock().is_ok_and(|state| {
                !matches!(state.status, CaptureStatus::Stopped | CaptureStatus::Failed)
                    && (state.mode.is_session()
                        || state.settings.as_ref().is_some_and(CaptureSettings::is_session))
            }),
            _ => false,
        };
        let result: Result<Reply> = (|| match command {
            Command::GetRecordingDefaults => Ok(recording_defaults_reply(self.read_defaults()?)),
            Command::ChangeRecordingDefaults { change } => {
                use laqtah_contract::RecordingChange::*;
                let supported = match &change {
                    Target(id) => {
                        capabilities::capture_targets()?.iter().any(|target| target.id == *id)
                    }
                    CaptureMode(mode) => {
                        *mode == laqtah_contract::CaptureMode::Replay
                            || capabilities::capabilities()?.supports_session_recording
                    }
                    Quality(quality) => capabilities::QUALITIES.contains(quality),
                    QualityPreset { quality, bitrate_kbps } => {
                        capabilities::QUALITIES.contains(quality)
                            && (3000..=100_000).contains(bitrate_kbps)
                    }
                    Codec(_) | Encoder(_) => true,
                    ReplaySeconds(seconds) => (2..=3600).contains(seconds),
                    ReplayStorage(_) => true,
                    SaveSeconds(seconds) => {
                        seconds.is_none_or(|seconds| (2..=3600).contains(&seconds))
                    }
                    VideoBitrate(kbps) => (3000..=100_000).contains(kbps),
                    AudioSource { id, enabled: true } => capabilities::capabilities()?
                        .audio_sources
                        .iter()
                        .any(|source| source.id == *id),
                    AudioVolume { id, percent } => {
                        *percent <= laqtah_contract::AudioVolume::MAX_PERCENT
                            && capabilities::capabilities()?
                                .audio_sources
                                .iter()
                                .any(|source| source.id == *id)
                    }
                    MicMono(_) => true,
                    AudioBitrate(kbps) => (64..=320).contains(kbps),
                    _ => true,
                };
                if !supported {
                    bail!("That recording option is unavailable");
                }
                let live_volume = match &change {
                    AudioVolume { id, percent } => Some((id.clone(), *percent)),
                    _ => None,
                };
                let defaults = self.change_defaults(|defaults| match change {
                    Target(id) => defaults.target_id = id,
                    CaptureMode(mode) => defaults.mode = mode,
                    Quality(quality) => defaults.quality = Some(quality),
                    QualityPreset { quality, bitrate_kbps } => {
                        defaults.quality = Some(quality);
                        defaults.video_bitrate_kbps = bitrate_kbps;
                    }
                    Codec(codec) => defaults.codec = codec,
                    Encoder(encoder) => defaults.encoder = encoder,
                    ReplaySeconds(seconds) => defaults.replay_seconds = seconds,
                    ReplayStorage(storage) => defaults.replay_storage = storage,
                    VideoBitrate(kbps) => defaults.video_bitrate_kbps = kbps,
                    AudioSource { id, enabled } => {
                        if enabled && !defaults.audio_source_ids.contains(&id) {
                            defaults.audio_source_ids.push(id);
                        } else if !enabled {
                            defaults.audio_source_ids.retain(|source| source != &id);
                        }
                    }
                    AudioVolume { id, percent } => defaults.set_audio_volume(&id, percent),
                    MicMono(enabled) => defaults.mic_mono = enabled,
                    CompatibilityMix(enabled) => defaults.audio_mix_first = enabled,
                    AudioBitrate(kbps) => defaults.audio_bitrate_kbps = kbps,
                    AutoRecord(enabled) => defaults.auto_record = enabled,
                    SaveSeconds(seconds) => defaults.save_seconds = seconds,
                })?;
                if let Some((id, percent)) = live_volume {
                    self.apply_live_audio_volume(&id, percent);
                }
                Ok(recording_defaults_reply(defaults))
            }
            Command::Capabilities => {
                let mut capabilities = capabilities::capabilities()?;
                let root = self.library()?.root().to_path_buf();
                capabilities.memory = Some(crate::system::memory_info(&root));
                Ok(Reply::Capabilities { capabilities })
            }
            Command::Status => {
                // The snapshot of what the compositor sees travels with every status; the
                // interface shows it while the recorder idles. A running session announces
                // its own game through its settings.
                let mut state =
                    self.state.lock().map_err(|_| anyhow::anyhow!("State unavailable"))?.clone();
                state.detected_game =
                    matches!(state.status, CaptureStatus::Stopped | CaptureStatus::Failed)
                        .then(|| laqtah_detect::snapshot(&self.detect))
                        .flatten();
                Ok(Reply::Status { state })
            }
            Command::StartCapture { mut settings } => {
                // The user never types a game name: what the compositor sees when the
                // recording starts decides the folder this session's clips are filed
                // under.
                if let Some(detected) = laqtah_detect::snapshot(&self.detect) {
                    settings.game_name = Some(detected);
                }
                self.engine_request(engine::Action::Start(settings))
            }
            Command::StartConfiguredCapture => {
                let mut settings = self.configured_settings()?;
                if settings.target_id == "portal" {
                    settings.restore_portal_session = false;
                }
                settings.game_name = laqtah_detect::snapshot(&self.detect);
                self.engine_request(engine::Action::Start(settings))
            }
            Command::SaveClip { request } => {
                // A full session is already being written; a replay save is not just busy, it
                // does not exist in this mode. The hotkey and tray take the same refusal path.
                let session_mode = self.state.lock().is_ok_and(|state| {
                    !matches!(state.status, CaptureStatus::Stopped | CaptureStatus::Failed)
                        && (state.mode.is_session()
                            || state.settings.as_ref().is_some_and(CaptureSettings::is_session))
                });
                if session_mode {
                    bail!("{SESSION_SAVE_MESSAGE}");
                }
                // The global shortcut is pressed while inside the game, so the freshest
                // detection is the honest owner of this replay. A titlebar save sees our
                // own window (never a game), which keeps the session's name.
                if let Some(detected) = laqtah_detect::snapshot(&self.detect)
                    && let Ok(mut state) = self.state.lock()
                    && let Some(settings) = state.settings.as_mut()
                {
                    settings.game_name = Some(detected);
                }
                self.engine_request(engine::Action::Save(request))
            }
            Command::MicLevel { id } => {
                // Serializing with the start path is what closes the race where a settings poll
                // lands between a start request and the engine opening the source.
                let _admission =
                    self.admission.lock().map_err(|_| anyhow::anyhow!("Controller unavailable"))?;
                let idle = self.state.lock().is_ok_and(|state| {
                    matches!(state.status, CaptureStatus::Stopped | CaptureStatus::Failed)
                });
                if self.mic_test_suspended.load(Ordering::SeqCst)
                    && idle
                    && !self.recorder_busy()
                    && !self.recorder_saving()
                {
                    // A failed or lost capture released the engine: the page may test again.
                    self.mic_test_suspended.store(false, Ordering::SeqCst);
                }
                if self.mic_test_suspended.load(Ordering::SeqCst) {
                    return Ok(Reply::MicLevel {
                        level: 0,
                        reason: Some(
                            "The microphone test is paused while a recording is running.".into(),
                        ),
                    });
                }
                let (level, reason) = self.mic_meter.poll(&id);
                Ok(Reply::MicLevel { level, reason })
            }
            Command::StopCapture => {
                let reply = self.engine_request(engine::Action::Stop);
                if reply.is_ok() {
                    self.mic_test_suspended.store(false, Ordering::SeqCst);
                }
                reply
            }
            Command::ListClips => Ok(Reply::Clips { clips: self.library()?.scan()? }),
            Command::DeleteClip { clip_id } => {
                let _guard =
                    self.begin_media(MEDIA_WAIT, "Wait for the media job before deleting a clip")?;
                self.library()?.delete(&clip_id)?;
                Ok(Reply::Deleted { clip_id })
            }
            Command::RestoreClip { clip_id } => {
                let _guard =
                    self.begin_media(MEDIA_WAIT, "Wait for the media job before restoring a clip")?;
                let clip = self.library()?.restore(&clip_id)?;
                Ok(Reply::Restored { clip })
            }
            Command::ClipEdits { clip_id } => {
                let (path, metadata) = self.library()?.locate(&clip_id)?;
                let streams = metadata
                    .audio_tracks
                    .iter()
                    .filter(|track| !track.is_combined)
                    .map(|track| track.stream_index)
                    .collect::<Vec<_>>();
                let edits = laqtah_media::edits::load_for(
                    &path,
                    &clip_id,
                    metadata.duration_seconds,
                    &streams,
                );
                Ok(Reply::ClipEdits { clip_id, edits })
            }
            Command::OpenClip { clip_id } => {
                let _guard = self.begin_media(MEDIA_WAIT, "A media job is already running")?;
                let path = self.library()?.find(&clip_id)?;
                Ok(Reply::ClipPrepared {
                    clip: editor::prepare_cancellable(&path, &clip_id, &self.cancel)?,
                })
            }
            Command::PrepareClipPlayback { clip_id } => {
                let _guard = self.begin_media(MEDIA_WAIT, "A media job is already running")?;
                let library = self.library()?;
                let path = library.find(&clip_id).or_else(|error| {
                    let path = PathBuf::from(&clip_id);
                    if path.is_absolute() && path.is_file() { Ok(path) } else { Err(error) }
                })?;
                Ok(Reply::ClipPlayback {
                    clip: editor::prepare_playback(&path, &clip_id, &self.cancel)?,
                })
            }
            Command::PrepareEditorSource { clip_id } => {
                let _guard = self.begin_media(MEDIA_WAIT, "A media job is already running")?;
                let library = self.library()?;
                let path = library.find(&clip_id).or_else(|error| {
                    let path = PathBuf::from(&clip_id);
                    if path.is_absolute() && path.is_file() { Ok(path) } else { Err(error) }
                })?;
                Ok(Reply::ClipPrepared {
                    clip: editor::prepare_cancellable(&path, &clip_id, &self.cancel)?,
                })
            }
            Command::ExportClip { edits } => {
                let _guard = self.begin_media(MEDIA_WAIT, "A media job is already running")?;
                *self.job.lock().map_err(|_| anyhow::anyhow!("Job unavailable"))? =
                    JobStatus { running: true, ..JobStatus::default() };
                let result = (|| {
                    let library = self.library()?;
                    let (path, _) = library.locate(&edits.clip_id)?;
                    let folder = path.parent().context("Missing folder")?.join("Exports");
                    std::fs::create_dir_all(&folder)?;
                    let dest =
                        folder.join(format!("{}-export.mp4", laqtah_media::library::new_clip_id()));
                    let inputs = timeline_export_inputs(&library, &path, &edits)?;
                    let seconds = laqtah_media::editor::export_timeline_cancellable(
                        &laqtah_media::tools::ffmpeg(),
                        &inputs,
                        &edits,
                        &ExportOptions::default(),
                        &dest,
                        self.cancel.clone(),
                        |p| {
                            if let Ok(mut job) = self.job.lock() {
                                job.progress = p;
                            }
                        },
                    )?;
                    Ok((dest, seconds))
                })();
                let mut job = self.job.lock().map_err(|_| anyhow::anyhow!("Job unavailable"))?;
                job.running = false;
                match result {
                    Ok((dest, duration_seconds)) => {
                        let path = dest.to_string_lossy().to_string();
                        job.output = Some(path.clone());
                        Ok(Reply::Exported { path, duration_seconds })
                    }
                    Err(e) => {
                        job.error = Some(format!("{e:#}"));
                        Err(e)
                    }
                }
            }
            Command::ExportProject { edits, options } => {
                use laqtah_contract::{ExportDestination, ExportFormat};
                let _guard = self.begin_media(MEDIA_WAIT, "A media job is already running")?;
                *self.job.lock().map_err(|_| anyhow::anyhow!("Job unavailable"))? =
                    JobStatus { running: true, ..JobStatus::default() };
                let result: Result<Reply> = (|| {
                    if options.destination == ExportDestination::Library
                        && options.format != ExportFormat::Mp4
                    {
                        anyhow::bail!("GIF exports are saved to an Exports folder");
                    }
                    let library = self.library()?;
                    let (source, original) = library.locate(&edits.clip_id)?;
                    let mut inputs = vec![source.clone()];
                    for source_id in &edits.sources {
                        let path = library.find(source_id).or_else(|error| {
                            let path = PathBuf::from(source_id);
                            if path.is_absolute() && path.is_file() { Ok(path) } else { Err(error) }
                        })?;
                        inputs.push(path);
                    }
                    let report = |p: f64| {
                        if let Ok(mut job) = self.job.lock() {
                            job.progress = p;
                        }
                    };
                    match options.destination {
                        ExportDestination::Library => {
                            let dest = library::trimmed_copy_destination(&source)?;
                            laqtah_media::editor::export_timeline_cancellable(
                                &laqtah_media::tools::ffmpeg(),
                                &inputs,
                                &edits,
                                &options,
                                &dest,
                                self.cancel.clone(),
                                report,
                            )?;
                            let info = match laqtah_media::media::probe(
                                &laqtah_media::tools::ffprobe(),
                                &dest,
                            ) {
                                Ok(info) => info,
                                Err(error) => {
                                    let _ = std::fs::remove_file(&dest);
                                    return Err(error);
                                }
                            };
                            let clip_id = library::new_clip_id();
                            let mut metadata = library::metadata_for(
                                &clip_id,
                                &info,
                                &[],
                                original.game.as_deref(),
                            );
                            metadata.created_at_unix = original.created_at_unix;
                            if metadata.audio_tracks.len() == 1 {
                                metadata.audio_tracks[0].label = "Mixed audio".into();
                            }
                            if let Err(error) = library.write_metadata(&dest, &metadata) {
                                let _ = std::fs::remove_file(&dest);
                                return Err(error);
                            }
                            let clip = library
                                .scan()?
                                .into_iter()
                                .find(|clip| clip.clip_id == clip_id)
                                .context("The new clip was not found in the library")?;
                            Ok(Reply::ClipCreated { clip })
                        }
                        ExportDestination::ExportsFolder => {
                            let folder =
                                source.parent().context("Missing clip folder")?.join("Exports");
                            std::fs::create_dir_all(&folder)?;
                            let dest = folder.join(format!(
                                "{}-export.{}",
                                laqtah_media::library::new_clip_id(),
                                options.format.extension()
                            ));
                            let seconds = laqtah_media::editor::export_timeline_cancellable(
                                &laqtah_media::tools::ffmpeg(),
                                &inputs,
                                &edits,
                                &options,
                                &dest,
                                self.cancel.clone(),
                                report,
                            )?;
                            Ok(Reply::Exported {
                                path: dest.to_string_lossy().to_string(),
                                duration_seconds: seconds,
                            })
                        }
                    }
                })();
                let mut job = self.job.lock().map_err(|_| anyhow::anyhow!("Job unavailable"))?;
                job.running = false;
                match result {
                    Ok(reply) => {
                        match &reply {
                            Reply::Exported { path, .. }
                            | Reply::ClipCreated {
                                clip: laqtah_contract::ClipSummary { path, .. },
                            } => {
                                job.output = Some(path.clone());
                            }
                            _ => {}
                        }
                        Ok(reply)
                    }
                    Err(e) => {
                        job.error = Some(format!("{e:#}"));
                        Err(e)
                    }
                }
            }
            Command::SaveClipCopy { edits } => {
                let _guard = self.begin_media(MEDIA_WAIT, "A media job is already running")?;
                *self.job.lock().map_err(|_| anyhow::anyhow!("Job unavailable"))? =
                    JobStatus { running: true, ..JobStatus::default() };
                let result = (|| {
                    let library = self.library()?;
                    let (source, original) = library.locate(&edits.clip_id)?;
                    let dest = library::trimmed_copy_destination(&source)?;
                    let inputs = timeline_export_inputs(&library, &source, &edits)?;
                    laqtah_media::editor::export_timeline_cancellable(
                        &laqtah_media::tools::ffmpeg(),
                        &inputs,
                        &edits,
                        &ExportOptions::default(),
                        &dest,
                        self.cancel.clone(),
                        |p| {
                            if let Ok(mut job) = self.job.lock() {
                                job.progress = p;
                            }
                        },
                    )?;
                    let info = laqtah_media::media::probe(&laqtah_media::tools::ffprobe(), &dest)?;
                    let clip_id = library::new_clip_id();
                    let mut metadata =
                        library::metadata_for(&clip_id, &info, &[], original.game.as_deref());
                    // Keep the clip in its original game group and date instead of resetting
                    // its metadata like a brand-new recording.
                    metadata.created_at_unix = original.created_at_unix;
                    if metadata.audio_tracks.len() == 1 {
                        metadata.audio_tracks[0].label = "Mixed audio".into();
                    }
                    if let Err(error) = library.write_metadata(&dest, &metadata) {
                        let _ = std::fs::remove_file(&dest);
                        return Err(error);
                    }
                    let clip = library
                        .scan()?
                        .into_iter()
                        .find(|clip| clip.clip_id == clip_id)
                        .context("The new clip was not found in the library")?;
                    Ok(clip)
                })();
                let mut job = self.job.lock().map_err(|_| anyhow::anyhow!("Job unavailable"))?;
                job.running = false;
                match result {
                    Ok(clip) => {
                        job.output = Some(clip.path.clone());
                        Ok(Reply::ClipCreated { clip })
                    }
                    Err(e) => {
                        job.error = Some(format!("{e:#}"));
                        Err(e)
                    }
                }
            }
            Command::UpdateClipTrim { edits } => {
                let _guard = self.begin_media(MEDIA_WAIT, "A media job is already running")?;
                *self.job.lock().map_err(|_| anyhow::anyhow!("Job unavailable"))? =
                    JobStatus { running: true, ..JobStatus::default() };
                let result = (|| {
                    let library = self.library()?;
                    let (source, original) = library.locate(&edits.clip_id)?;
                    let work = laqtah_media::catalog::Catalog::dir(library.root()).join("tmp");
                    std::fs::create_dir_all(&work)?;
                    let temp = work.join(format!("{}.trim.mp4", library::new_clip_id()));
                    let inputs = timeline_export_inputs(&library, &source, &edits)?;
                    if let Err(error) = laqtah_media::editor::export_timeline_cancellable(
                        &laqtah_media::tools::ffmpeg(),
                        &inputs,
                        &edits,
                        &ExportOptions::default(),
                        &temp,
                        self.cancel.clone(),
                        |p| {
                            if let Ok(mut job) = self.job.lock() {
                                job.progress = p;
                            }
                        },
                    ) {
                        let _ = std::fs::remove_file(&temp);
                        return Err(error);
                    }
                    let info =
                        match laqtah_media::media::probe(&laqtah_media::tools::ffprobe(), &temp) {
                            Ok(info) => info,
                            Err(error) => {
                                let _ = std::fs::remove_file(&temp);
                                return Err(error);
                            }
                        };
                    let mut metadata = library::metadata_for(
                        &original.clip_id,
                        &info,
                        &[],
                        original.game.as_deref(),
                    );
                    metadata.created_at_unix = original.created_at_unix;
                    if metadata.audio_tracks.len() == 1 {
                        metadata.audio_tracks[0].label = "Mixed audio".into();
                    }
                    // Keep the old file until the catalog write succeeds so a failed update
                    // can put the original back unchanged.
                    let backup = work.join(format!("{}.backup.mp4", library::new_clip_id()));
                    if let Err(error) = std::fs::rename(&source, &backup) {
                        let _ = std::fs::remove_file(&temp);
                        return Err(error)
                            .with_context(|| format!("Could not replace {}", source.display()));
                    }
                    if let Err(error) = std::fs::rename(&temp, &source) {
                        let _ = std::fs::rename(&backup, &source);
                        let _ = std::fs::remove_file(&temp);
                        return Err(error)
                            .with_context(|| format!("Could not replace {}", source.display()));
                    }
                    if let Err(error) = library.write_metadata(&source, &metadata) {
                        let _ = std::fs::remove_file(&source);
                        let _ = std::fs::rename(&backup, &source);
                        return Err(error);
                    }
                    let _ = std::fs::remove_file(&backup);
                    laqtah_media::edits::remove(library.root(), &edits.clip_id);
                    laqtah_media::edits::remove_drafts_for_clip(library.root(), &edits.clip_id);
                    for cover in library::covers_of(&source, &edits.clip_id) {
                        let _ = std::fs::remove_file(cover);
                    }
                    if let Ok(cache) = editor::editor_cache_dir() {
                        let _ = std::fs::remove_file(
                            cache.join(format!("thumb-{:x}.png", library::id_hash(&edits.clip_id))),
                        );
                    }
                    if let Ok(paths) = laqtah_storage::config::Paths::runtime_dir() {
                        let _ = std::fs::remove_dir_all(paths.join("shots").join(&edits.clip_id));
                    }
                    let clip = library
                        .scan()?
                        .into_iter()
                        .find(|clip| clip.clip_id == edits.clip_id)
                        .context("The updated clip was not found in the library")?;
                    Ok(clip)
                })();
                let mut job = self.job.lock().map_err(|_| anyhow::anyhow!("Job unavailable"))?;
                job.running = false;
                match result {
                    Ok(clip) => {
                        job.output = Some(clip.path.clone());
                        Ok(Reply::ClipUpdated { clip })
                    }
                    Err(e) => {
                        job.error = Some(format!("{e:#}"));
                        Err(e)
                    }
                }
            }
            Command::JobStatus => Ok(Reply::Job {
                status: self.job.lock().map_err(|_| anyhow::anyhow!("Job unavailable"))?.clone(),
            }),
            Command::CancelJob => {
                self.cancel.store(true, Ordering::Relaxed);
                Ok(Reply::Job {
                    status: self
                        .job
                        .lock()
                        .map_err(|_| anyhow::anyhow!("Job unavailable"))?
                        .clone(),
                })
            }
            Command::DesktopStatus => Ok(Reply::Desktop {
                status: self
                    .desktop
                    .lock()
                    .map_err(|_| anyhow::anyhow!("Desktop status unavailable"))?
                    .clone(),
            }),
            Command::UpdateStatus => Ok(Reply::UpdateStatus { status: self.update_status()? }),
            Command::CheckForUpdates => {
                let status = self.check_for_updates(laqtah_update::CheckTrigger::Manual)?;
                Ok(Reply::UpdateStatus { status })
            }
            Command::SkipUpdate { version } => self.skip_update(&version),
            Command::SetUpdateSettings { enabled, channel } => {
                self.set_update_settings(enabled, channel)
            }
            Command::LibraryRoot => self.library_reply(),
            Command::SetStorageLimit { gigabytes } => {
                self.change_defaults(|settings| settings.keep_gb = gigabytes)?;
                self.library_reply()
            }
            Command::SetTrashRetentionDays { days } => {
                let _guard = self.begin_media(
                    MEDIA_WAIT,
                    "Wait for the media job before changing trash retention",
                )?;
                self.change_defaults(|settings| settings.trash_retention_days = days)?;
                let library = self.library()?;
                let purged =
                    library.purge_expired_trash(days, laqtah_media::library::unix_seconds());
                if purged > 0 {
                    eprintln!("Trash cleanup removed {purged} expired item(s)");
                }
                self.library_reply()
            }
            Command::SetLibrary { root } => {
                let _guard = self.begin_media(MEDIA_WAIT, "Wait for the current media job")?;
                let path = PathBuf::from(root);
                if !path.is_absolute() {
                    bail!("Choose an absolute library folder");
                }
                self.engine_request(engine::Action::Library(path.clone()))?;
                *self.library.lock().map_err(|_| anyhow::anyhow!("Library unavailable"))? =
                    Library::new(path.clone());
                self.library_reply()
            }
            Command::Thumbnail { clip_id } => {
                let _guard = self.begin_media(MEDIA_WAIT, "Media busy")?;
                let path = self.library()?.find(&clip_id)?;
                if let Some(cover) = library::covers_of(&path, &clip_id).pop() {
                    return Ok(Reply::Thumbnail { clip_id, path: cover.to_string_lossy().into() });
                }
                let hash = library::id_hash(&clip_id);
                let dest = editor::editor_cache_dir()?.join(format!("thumb-{hash:x}.png"));
                std::fs::create_dir_all(dest.parent().context("Missing cache")?)?;
                if !dest.exists() {
                    editor::frame_cancellable(
                        &laqtah_media::tools::ffmpeg(),
                        &path,
                        0.0,
                        &dest,
                        320,
                        &self.cancel,
                    )?;
                }
                Ok(Reply::Thumbnail { clip_id, path: dest.to_string_lossy().into() })
            }
            Command::SetFavorite { clip_id, favorite } => {
                let _guard = self.begin_media(MEDIA_WAIT, "Media busy")?;
                self.library()?.set_favorite(&clip_id, favorite)?;
                Ok(Reply::Clips { clips: self.library()?.scan()? })
            }
            Command::ClipShots { clip_id } => {
                let _guard = self.begin_media(MEDIA_WAIT, "Media busy")?;
                let path = self.library()?.find(&clip_id)?;
                // Three stills tell whether it is worth opening the clip; they are cached
                // per clip in the runtime folder until it dies with the session.
                let clip =
                    self.library()?.scan()?.into_iter().find(|summary| summary.clip_id == clip_id);
                let duration = clip.map(|clip| clip.duration_seconds).unwrap_or(0.0);
                let root =
                    laqtah_storage::config::Paths::runtime_dir()?.join("shots").join(&clip_id);
                std::fs::create_dir_all(&root)?;
                let seconds = [0.25f64, 0.5, 0.75].map(|fraction| fraction * duration);
                let mut paths = Vec::new();
                let mut working = true;
                for (index, second) in seconds.into_iter().enumerate() {
                    let dest = root.join(format!("{index}.png"));
                    if !dest.exists()
                        && working
                        && let Err(error) = editor::frame_cancellable(
                            &laqtah_media::tools::ffmpeg(),
                            &path,
                            second,
                            &dest,
                            480,
                            &self.cancel,
                        )
                    {
                        eprintln!("Shot {index} failed: {error:#}");
                        working = false;
                    }
                    if dest.exists() {
                        paths.push(dest.to_string_lossy().into());
                    }
                }
                Ok(Reply::Shots { clip_id, paths })
            }
            Command::SetCover { clip_id, seconds } => {
                let _guard = self.begin_media(MEDIA_WAIT, "Media busy")?;
                if !(seconds.is_finite() && seconds >= 0.0) || seconds > 24.0 * 3600.0 {
                    bail!("Choose a frame inside the clip");
                }
                let path = self.library()?.find(&clip_id)?;
                let previous = library::covers_of(&path, &clip_id);
                let dest = library::next_cover_path(&path, &clip_id);
                editor::frame_cancellable(
                    &laqtah_media::tools::ffmpeg(),
                    &path,
                    seconds,
                    &dest,
                    640,
                    &self.cancel,
                )?;
                for before in previous {
                    if before != dest {
                        let _ = std::fs::remove_file(before);
                    }
                }
                let stamp = dest.to_string_lossy().to_string();
                Ok(Reply::Thumbnail { clip_id, path: stamp })
            }
            Command::ExportMontage { clip_ids } => {
                let _guard = self.begin_media(MEDIA_WAIT, "A media job is already running")?;
                *self.job.lock().map_err(|_| anyhow::anyhow!("Job unavailable"))? =
                    JobStatus { running: true, ..JobStatus::default() };
                let result = (|| {
                    let mut clips = Vec::new();
                    for clip_id in &clip_ids {
                        clips.push(self.library()?.find(clip_id)?);
                    }
                    let game = self
                        .library()?
                        .scan()?
                        .into_iter()
                        .find(|clip| clip.clip_id == clip_ids[0])
                        .and_then(|clip| clip.game);
                    let folder = self.library()?.folder_for(game.as_deref());
                    std::fs::create_dir_all(&folder)?;
                    let dest = folder.join(format!("montage-{}.mp4", library::new_clip_id()));
                    let seconds = editor::montage(
                        &laqtah_media::tools::ffmpeg(),
                        &clips,
                        &dest,
                        self.cancel.clone(),
                        |p| {
                            if let Ok(mut job) = self.job.lock() {
                                job.progress = p;
                            }
                        },
                    )?;
                    Ok((dest, seconds))
                })();
                let mut job = self.job.lock().map_err(|_| anyhow::anyhow!("Job unavailable"))?;
                job.running = false;
                match result {
                    Ok((dest, duration_seconds)) => {
                        let path = dest.to_string_lossy().to_string();
                        job.output = Some(path.clone());
                        Ok(Reply::Exported { path, duration_seconds })
                    }
                    Err(e) => {
                        job.error = Some(format!("{e:#}"));
                        Err(e)
                    }
                }
            }
            Command::ConfigureShortcut => {
                let mut bindings = self
                    .desktop
                    .lock()
                    .map_err(|_| anyhow::anyhow!("Desktop unavailable"))?
                    .shortcut_list();
                if bindings.is_empty() {
                    bindings.push(SaveShortcut::new(DEFAULT_REPLAY_SHORTCUT, None));
                }
                self.begin_shortcut(true, bindings)?;
                Ok(Reply::Desktop {
                    status: self
                        .desktop
                        .lock()
                        .map_err(|_| anyhow::anyhow!("Desktop unavailable"))?
                        .clone(),
                })
            }
            Command::BindShortcut { preferred_trigger, seconds } => {
                let binding = SaveShortcut::new(preferred_trigger, seconds);
                let stored = laqtah_storage::shortcuts::StoredShortcuts::update(|stored| {
                    stored.bind(binding)
                })?;
                let active = stored.active();
                {
                    let mut status =
                        self.desktop.lock().map_err(|_| anyhow::anyhow!("Desktop unavailable"))?;
                    status.set_shortcuts(active.clone());
                    status.shortcut_disabled = stored.disabled;
                    status.shortcut_error = None;
                    status.shortcut_pending = !active.is_empty();
                }
                if active.is_empty() {
                    self.stop_shortcuts()?;
                } else {
                    self.begin_shortcut(false, active)?;
                }
                Ok(Reply::Desktop {
                    status: self
                        .desktop
                        .lock()
                        .map_err(|_| anyhow::anyhow!("Desktop unavailable"))?
                        .clone(),
                })
            }
            Command::RemoveShortcut { trigger } => {
                let stored = laqtah_storage::shortcuts::StoredShortcuts::update(|stored| {
                    stored.remove(&trigger);
                    Ok(())
                })?;
                let active = stored.active();
                if active.is_empty() {
                    // Stop first so a completion from the old generation cannot restore the
                    // list after we clear it below.
                    self.stop_shortcuts()?;
                }
                {
                    let mut status =
                        self.desktop.lock().map_err(|_| anyhow::anyhow!("Desktop unavailable"))?;
                    status.set_shortcuts(active.clone());
                    status.shortcut_disabled = stored.disabled;
                    status.shortcut_error = None;
                    status.shortcut_pending = !active.is_empty();
                }
                if !active.is_empty() {
                    self.begin_shortcut(false, active)?;
                }
                Ok(Reply::Desktop {
                    status: self
                        .desktop
                        .lock()
                        .map_err(|_| anyhow::anyhow!("Desktop unavailable"))?
                        .clone(),
                })
            }
            Command::ClearShortcuts | Command::DisableShortcut => {
                let stored = laqtah_storage::shortcuts::StoredShortcuts::update(|stored| {
                    stored.clear();
                    Ok(())
                })?;
                // Stop first so a completion from the old generation cannot restore the list
                // after the clear below.
                self.stop_shortcuts()?;
                {
                    let mut status =
                        self.desktop.lock().map_err(|_| anyhow::anyhow!("Desktop unavailable"))?;
                    status.set_shortcuts(Vec::new());
                    status.shortcut_disabled = stored.disabled;
                    status.shortcut_error = None;
                    status.shortcut_pending = false;
                }
                Ok(Reply::Desktop {
                    status: self
                        .desktop
                        .lock()
                        .map_err(|_| anyhow::anyhow!("Desktop unavailable"))?
                        .clone(),
                })
            }
            Command::SetSaveSound { enabled } => {
                laqtah_storage::settings::StoredSettings::update(|stored| {
                    stored.save_sound = enabled;
                })?;
                let mut status =
                    self.desktop.lock().map_err(|_| anyhow::anyhow!("Desktop unavailable"))?;
                status.save_sound = enabled;
                Ok(Reply::Desktop { status: status.clone() })
            }
            Command::SetAutostart { enabled } => {
                // Apply the platform entry first; a refused write must not be persisted as an
                // enabled preference. The status keeps the specific reason for Settings.
                crate::desktop::set_autostart(enabled).map_err(|error| {
                    if let Ok(mut status) = self.desktop.lock() {
                        status.autostart_error =
                            Some(format!("Start at login could not be changed: {error:#}"));
                    }
                    anyhow::anyhow!("Start at login could not be changed: {error:#}")
                })?;
                {
                    let mut status =
                        self.desktop.lock().map_err(|_| anyhow::anyhow!("Desktop unavailable"))?;
                    status.autostart = enabled;
                    status.autostart_error = None;
                }
                self.change_defaults(|stored| stored.autostart = enabled)?;
                let status =
                    self.desktop.lock().map_err(|_| anyhow::anyhow!("Desktop unavailable"))?;
                Ok(Reply::Desktop { status: status.clone() })
            }
            Command::Shutdown => self.shutdown(),
        })();
        let reply = result.unwrap_or_else(|e| Reply::Error { message: format!("{e:#}") });
        match &reply {
            Reply::Exported { .. } => self.feedback.push(crate::desktop::Notice::Exported),
            // Saving while idle is a no-op, not a failure: the shortcut and tray can both fire
            // between sessions, and an error banner there just looks like the recorder broke.
            Reply::Error { message }
                if reports_failure
                    && !self.is_quitting()
                    && !message.to_ascii_lowercase().contains("before saving a replay") =>
            {
                if save_failure_is_audible {
                    self.play_save_sound(crate::sound::Tone::Failure);
                }
                self.feedback
                    .push(crate::desktop::Notice::Error { message: message.clone(), always: false })
            }
            _ => {}
        }
        reply
    }
    pub fn is_quitting(&self) -> bool {
        self.quitting.load(Ordering::SeqCst)
    }

    pub(crate) fn recorder_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    /// Whether a save worker is still using the capture engine's socket.
    pub(crate) fn recorder_saving(&self) -> bool {
        self.save_active.load(Ordering::SeqCst)
    }

    fn begin_media(
        &self,
        wait: Duration,
        message: &'static str,
    ) -> Result<std::sync::MutexGuard<'_, ()>> {
        let media = wait_for_media_slot(&self.media_lock, wait, message)?;
        let _admission =
            self.admission.lock().map_err(|_| anyhow::anyhow!("Controller unavailable"))?;
        if self.is_quitting() {
            bail!("Laqtah is quitting; no new media job was started");
        }
        self.cancel.store(false, Ordering::SeqCst);
        Ok(media)
    }

    fn read_defaults(&self) -> Result<laqtah_storage::settings::StoredSettings> {
        Ok(laqtah_storage::settings::StoredSettings::load().unwrap_or_default())
    }

    fn configured_settings(&self) -> Result<CaptureSettings> {
        let stored = self.read_defaults()?;
        if stored.target_id.is_empty() {
            bail!("Open Settings and choose a capture target before recording");
        }
        Ok(stored.capture())
    }

    pub(crate) fn change_defaults(
        &self,
        change: impl FnOnce(&mut laqtah_storage::settings::StoredSettings),
    ) -> Result<laqtah_storage::settings::StoredSettings> {
        let _admission =
            self.admission.lock().map_err(|_| anyhow::anyhow!("Controller unavailable"))?;
        if self.is_quitting() {
            bail!("Laqtah is quitting");
        }
        let before = self.read_defaults()?;
        let mut desired = before.clone();
        change(&mut desired);
        // An automatic-recording preference, the save length or a per-source level may change
        // during capture; other recording settings may not.
        let mut options_before = before.clone();
        options_before.auto_record = desired.auto_record;
        options_before.keep_gb = desired.keep_gb;
        options_before.trash_retention_days = desired.trash_retention_days;
        options_before.save_seconds = desired.save_seconds;
        options_before.save_sound = desired.save_sound;
        options_before.autostart = desired.autostart;
        options_before.updater = desired.updater.clone();
        options_before.audio_volumes = desired.audio_volumes.clone();
        let active = self.state.lock().map_err(|_| anyhow::anyhow!("State unavailable"))?.status;
        if desired != options_before
            && (self.recorder_busy()
                || !matches!(active, CaptureStatus::Stopped | CaptureStatus::Failed))
        {
            bail!("Stop recording before changing recording options; the replay buffer was kept");
        }
        desired.merge_changes(&before)
    }

    pub(crate) fn desktop_error(&self, message: &str) {
        self.feedback.push(crate::desktop::Notice::Error { message: message.into(), always: true });
    }

    /// Sends a volume change to a running capture. A refused level must not fail the setting
    /// write or the recording itself, so this only reports the reason to the log.
    fn apply_live_audio_volume(&self, id: &str, percent: u8) {
        let active = self.state.lock().is_ok_and(|state| {
            matches!(
                state.status,
                CaptureStatus::Starting
                    | CaptureStatus::Filling
                    | CaptureStatus::Ready
                    | CaptureStatus::Recording
                    | CaptureStatus::Saving
            ) && state
                .settings
                .as_ref()
                .is_some_and(|settings| settings.audio_source_ids.iter().any(|source| source == id))
        });
        if active
            && let Err(error) =
                self.engine_request(engine::Action::AudioVolume { id: id.into(), percent })
        {
            eprintln!("The live audio level for {id} was not applied: {error:#}");
        }
    }

    pub(crate) fn open_ui(
        &self,
        destination: laqtah_ipc::ui_instance::Target,
        token: Option<&str>,
    ) -> Result<()> {
        if self.is_quitting() {
            bail!("Laqtah is quitting");
        }
        let _launch = self.ui_launch.lock().map_err(|_| anyhow::anyhow!("Window unavailable"))?;
        if self.is_quitting() {
            bail!("Laqtah is quitting");
        }
        if laqtah_ipc::ui_instance::activate(destination.clone()).is_ok() {
            return Ok(());
        }
        if laqtah_ipc::ui_instance::is_open() {
            bail!("Laqtah's window is opening or closing; try again shortly");
        }
        self.reap_ui_children();
        let mut children =
            self.ui_children.lock().map_err(|_| anyhow::anyhow!("Window unavailable"))?;
        if !children.is_empty() {
            bail!("Laqtah's window is still starting; try again shortly");
        }
        let mut command = std::process::Command::new(std::env::current_exe()?);
        use laqtah_ipc::ui_instance::Target;
        match destination {
            Target::Window => {}
            Target::Clips => {
                command.args(["--page", "clips"]);
            }
            Target::Settings => {
                command.args(["--page", "settings"]);
            }
            Target::Clip(id) => {
                command.args(["--open", &id]);
            }
        }
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        if let Some(token) = token {
            command.env("XDG_ACTIVATION_TOKEN", token);
        }
        children.push(command.spawn()?);
        Ok(())
    }

    fn reap_ui_children(&self) {
        if let Ok(mut children) = self.ui_children.lock() {
            children.retain_mut(|child| !matches!(child.try_wait(), Ok(Some(_))));
        }
    }

    fn close_ui(&self) -> Result<()> {
        let _launch = self.ui_launch.lock().map_err(|_| anyhow::anyhow!("Window unavailable"))?;
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            let closed = laqtah_ipc::ui_instance::close();
            self.reap_ui_children();
            let children =
                self.ui_children.lock().map_err(|_| anyhow::anyhow!("Window unavailable"))?;
            if children.is_empty() {
                return closed;
            }
            drop(children);
            closed?;
            if std::time::Instant::now() >= deadline {
                bail!(
                    "Laqtah's window is still starting or closing; choose Quit Laqtah again shortly"
                );
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    fn shutdown(&self) -> Result<Reply> {
        let _shutdown =
            self.shutdown_lock.lock().map_err(|_| anyhow::anyhow!("Shutdown unavailable"))?;
        if self.shutdown_complete.load(Ordering::SeqCst) {
            return Ok(Reply::Stopped);
        }
        {
            let _admission =
                self.admission.lock().map_err(|_| anyhow::anyhow!("Controller unavailable"))?;
            self.quitting.store(true, Ordering::SeqCst);
            self.cancel.store(true, Ordering::SeqCst);
            // Quit never leaves the test microphone open; the permanent shutdown below also
            // removes the worker itself.
            self.mic_meter.pause();
            if let Ok(mut desktop) = self.desktop.lock() {
                desktop.quitting = true;
            }
        }
        let result = (|| {
            let ui = self.close_ui();
            let media = wait_for_media_slot(
                &self.media_lock,
                Duration::from_secs(30),
                "Media is still stopping; choose Quit Laqtah again shortly",
            );
            // An accepted save/start finishes first; busy is never grounds to abandon Quit.
            // A detached save keeps its worker alive after the request reply was handed off,
            // so wait for `save_active` as well: GSR must never be stopped mid-save.
            let deadline = std::time::Instant::now() + Duration::from_secs(300);
            while self.recorder_busy() || self.recorder_saving() {
                if std::time::Instant::now() >= deadline {
                    bail!(
                        "Recorder is still finishing its command; choose Quit Laqtah again shortly"
                    );
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let stopped = self.engine_request_inner(engine::Action::Stop, true);
            stopped?;
            ui?;
            let _media = media?;
            let mut shortcut =
                self.shortcut.lock().map_err(|_| anyhow::anyhow!("Shortcut unavailable"))?;
            self.shortcut_generation.fetch_add(1, Ordering::SeqCst);
            if let Some(cancel) = self
                .shortcut_cancel
                .lock()
                .map_err(|_| anyhow::anyhow!("Shortcut unavailable"))?
                .take()
            {
                cancel.store(true, Ordering::SeqCst);
            }
            shortcut.take();
            drop(shortcut);
            self.engine_request_inner(engine::Action::Quit, true)?;
            if let Some(worker) = self
                .engine_worker
                .lock()
                .map_err(|_| anyhow::anyhow!("Recorder unavailable"))?
                .take()
            {
                worker
                    .join()
                    .map_err(|_| anyhow::anyhow!("Recorder stopped unexpectedly while quitting"))?;
            }
            self.feedback.stop();
            self.background_stop.store(true, Ordering::SeqCst);
            let workers = std::mem::take(
                &mut *self
                    .background_workers
                    .lock()
                    .map_err(|_| anyhow::anyhow!("Desktop unavailable"))?,
            );
            for worker in workers {
                let _ = worker.join();
            }
            self.mic_meter.shutdown();
            self.shutdown_complete.store(true, Ordering::SeqCst);
            Ok(Reply::Stopped)
        })();
        if result.is_err() {
            self.quitting.store(false, Ordering::SeqCst);
            if let Ok(mut desktop) = self.desktop.lock() {
                desktop.quitting = false;
            }
        }
        result
    }

    /// Stops the desktop listener and drops every registered binding. A later bind starts a new
    /// generation so a late result from the closed listener cannot overwrite it.
    fn stop_shortcuts(&self) -> Result<()> {
        self.shortcut_generation.fetch_add(1, Ordering::SeqCst);
        if let Some(cancel) =
            self.shortcut_cancel.lock().map_err(|_| anyhow::anyhow!("Shortcut unavailable"))?.take()
        {
            cancel.store(true, Ordering::SeqCst);
        }
        let mut shortcut =
            self.shortcut.lock().map_err(|_| anyhow::anyhow!("Shortcut unavailable"))?;
        shortcut.take();
        Ok(())
    }

    fn begin_shortcut(
        self: &Arc<Self>,
        configure: bool,
        bindings: Vec<SaveShortcut>,
    ) -> Result<()> {
        let _admission =
            self.admission.lock().map_err(|_| anyhow::anyhow!("Controller unavailable"))?;
        if self.is_quitting() {
            bail!("Laqtah is quitting");
        }
        if bindings.is_empty() {
            self.stop_shortcuts()?;
            return Ok(());
        }
        // A rebind supersedes the previous desktop session instead of waiting for its dialog.
        let generation = self.shortcut_generation.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(cancel) =
            self.shortcut_cancel.lock().map_err(|_| anyhow::anyhow!("Shortcut unavailable"))?.take()
        {
            cancel.store(true, Ordering::SeqCst);
        }
        {
            // Dropping the old handle stops its listener before new keys are registered.
            let mut slot =
                self.shortcut.lock().map_err(|_| anyhow::anyhow!("Shortcut unavailable"))?;
            slot.take();
        }
        {
            let mut status =
                self.desktop.lock().map_err(|_| anyhow::anyhow!("Desktop unavailable"))?;
            status.shortcut_pending = true;
            status.shortcut_error = None;
            status.set_shortcuts(bindings.clone());
        }
        let weak = Arc::downgrade(self);
        let desktop = self.desktop.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        *self.shortcut_cancel.lock().map_err(|_| anyhow::anyhow!("Shortcut unavailable"))? =
            Some(cancel.clone());
        let requested = bindings.clone();
        if let Err(error) =
            std::thread::Builder::new().name("shortcut-setup".into()).spawn(move || {
                let result =
                    crate::desktop::shortcut(desktop, weak.clone(), cancel, configure, requested);
                let Some(controller) = weak.upgrade() else {
                    return;
                };
                if controller.shortcut_generation.load(Ordering::SeqCst) != generation
                    || controller.is_quitting()
                {
                    return;
                }
                let Ok(mut slot) = controller.shortcut.lock() else {
                    return;
                };
                if controller.shortcut_generation.load(Ordering::SeqCst) != generation
                    || controller.is_quitting()
                {
                    return;
                }
                let Ok(mut status) = controller.desktop.lock() else {
                    return;
                };
                let result = result.and_then(|handle| {
                    handle.activate()?;
                    Ok(handle)
                });
                status.shortcut_pending = false;
                match result {
                    Ok(handle) => {
                        let accepted = handle.bindings().to_vec();
                        let error = handle.error().map(str::to_owned);
                        if error.is_none() && !accepted.is_empty() {
                            let stored =
                                laqtah_storage::shortcuts::StoredShortcuts::update(|stored| {
                                    stored.replace(accepted.clone());
                                    Ok(())
                                });
                            status.set_shortcuts(accepted);
                            status.shortcut_disabled = stored.is_ok_and(|stored| stored.disabled);
                            status.shortcut_error = None;
                        } else {
                            // Keep the configured rows when one key conflicts so the person can
                            // retry the named trigger instead of losing it.
                            status.shortcut_error = Some(error.unwrap_or_else(|| {
                                "The desktop did not accept any save key".into()
                            }));
                        }
                        *slot = Some(handle);
                    }
                    Err(error) => {
                        shortcut_setup_failed(&mut status, &format!("{error:#}"));
                    }
                }
            })
        {
            status_clear_pending(&self.desktop);
            return Err(error.into());
        }
        Ok(())
    }
    /// Starts and saves recordings on its own, from what the compositor reports.
    ///
    /// The watcher only ever fills the recorder queue through the same guarded path as
    /// the interface, never touches a running session it did not start with, and needs
    /// the game to be gone for a few polls before an autoplay session is closed out, so
    /// an alt-tab is not mistaken for the end of the game.
    fn watch_auto_record(self: &Arc<Self>) {
        let mut suppress: Option<String> = None;
        let mut game_gone: u32 = 0;
        let mut mine = false;
        loop {
            if self.background_stop.load(Ordering::SeqCst) {
                return;
            }
            std::thread::sleep(Duration::from_secs(2));
            if self.is_quitting() {
                continue;
            }
            let auto = laqtah_storage::settings::StoredSettings::load()
                .map(|stored| stored.auto_record)
                .unwrap_or(false);
            if !auto {
                suppress = None;
                game_gone = 0;
                mine = false;
                continue;
            }
            let status =
                self.state.lock().map(|locked| locked.status).unwrap_or(CaptureStatus::Stopped);
            if !matches!(status, CaptureStatus::Stopped | CaptureStatus::Failed) {
                if mine {
                    // Only sessions the watcher started are watched for the game going
                    // away; nobody's manual recording is closed behind their back.
                    let detected = laqtah_detect::snapshot(&self.detect);
                    game_gone = if detected.is_none() { game_gone + 1 } else { 0 };
                    if game_gone >= 4 {
                        game_gone = 0;
                        mine = false;
                        suppress = None;
                        // A full session has no replay save; Stop finalizes and files it.
                        let session =
                            self.state.lock().is_ok_and(|locked| locked.mode.is_session());
                        if !session {
                            let request = SaveRequest {
                                request_id: format!("auto-{}", library::unix_millis()),
                                seconds: None,
                            };
                            if let Reply::Error { message } =
                                self.handle(Command::SaveClip { request })
                            {
                                eprintln!("The autoplay save failed: {message}");
                            }
                        }
                        if let Err(error) = self.engine_request(engine::Action::Stop) {
                            eprintln!("The autoplay stop failed: {error:#}");
                        } else {
                            eprintln!("Autoplay: game gone, the recording was finished");
                        }
                    }
                } else {
                    // A game already announced by a manual session: keep it blocked
                    // until the session ends, and never steal the lead.
                    let announced = self.state.lock().ok().map(|locked| {
                        locked
                            .settings
                            .as_ref()
                            .and_then(|settings| settings.game_name.clone())
                            .filter(|game| !game.trim().is_empty())
                    });
                    if let Some(name) = announced.flatten() {
                        suppress = Some(name);
                    }
                }
                continue;
            }
            // Idle: the last game that played is no longer here, so it does not block.
            game_gone = 0;
            mine = false;
            let Some(game) = laqtah_detect::snapshot(&self.detect) else {
                suppress = None;
                continue;
            };
            if suppress.as_deref() == Some(game.as_str()) {
                continue;
            }
            let Ok(mut settings) = self.configured_settings() else {
                continue;
            };
            if settings.target_id.is_empty() || settings.target_id == "portal" {
                // Portal capture needs a fresh user choice. Game detection cannot select it.
                continue;
            }
            settings.game_name = Some(game.clone());
            match self.engine_request(engine::Action::Start(settings)) {
                Err(error) => eprintln!("Autoplay recording could not start: {error:#}"),
                Ok(_) => {
                    mine = true;
                    suppress = Some(game.clone());
                    eprintln!("Autoplay recording started for {game}");
                }
            }
        }
    }
    fn library(&self) -> Result<Library> {
        self.library.lock().map(|l| l.clone()).map_err(|_| anyhow::anyhow!("Library unavailable"))
    }

    fn library_reply(&self) -> Result<Reply> {
        let library = self.library()?;
        Ok(Reply::Library {
            root: library.root().to_string_lossy().into(),
            used_bytes: Some(library.disk_usage()),
            free_bytes: library::free_bytes(library.root()),
            limit_bytes: Some(Self::library_limit_bytes()),
            trash_retention_days: Self::trash_retention_days(),
        })
    }

    fn library_limit_bytes() -> u64 {
        let limit_gb =
            laqtah_storage::settings::StoredSettings::load().map_or(0, |settings| settings.keep_gb);
        u64::from(limit_gb) * 1024 * 1024 * 1024
    }

    fn trash_retention_days() -> u32 {
        laqtah_storage::settings::StoredSettings::load()
            .map_or(DEFAULT_TRASH_RETENTION_DAYS, |settings| settings.trash_retention_days)
    }

    fn engine_request(&self, action: engine::Action) -> Result<Reply> {
        self.engine_request_inner(action, false)
    }

    fn engine_request_inner(&self, action: engine::Action, shutdown: bool) -> Result<Reply> {
        let is_save = matches!(&action, engine::Action::Save(_));
        let is_start = matches!(&action, engine::Action::Start(_));
        let admission =
            self.admission.lock().map_err(|_| anyhow::anyhow!("Controller unavailable"))?;
        if self.is_quitting() && !shutdown {
            bail!("Laqtah is quitting; no new recorder command was started");
        }
        if self.busy.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            if is_save && self.recorder_saving() {
                bail!("A save is already running");
            }
            bail!("Recorder is busy; wait for the current save/start to finish");
        }
        if is_start {
            // Never let the settings test keep (or reopen) the input while the capture engine
            // opens it. The admission lock is held, so no MicLevel poll can slip in between.
            self.mic_test_suspended.store(true, Ordering::SeqCst);
            self.mic_meter.pause();
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let (accepted_tx, accepted_rx) = if is_save {
            let (tx, rx) = mpsc::sync_channel(1);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        if self
            .engine
            .try_send(engine::Request { action, reply: tx, accepted: accepted_tx })
            .is_err()
        {
            self.busy.store(false, Ordering::SeqCst);
            bail!("Recorder queue is unavailable");
        }
        drop(admission);
        if let Some(accepted) = accepted_rx {
            // The final reply belongs to the detached worker. Releasing the recorder-wide
            // busy flag here is what lets status, volume and stop requests through meanwhile.
            // A synchronous platform fallback (Windows WGC for now) only signals acceptance
            // after its save returned; keep the busy flag held and wait for that final reply.
            if accepted.recv_timeout(SAVE_ACCEPT_WAIT).is_ok() {
                self.busy.store(false, Ordering::SeqCst);
            }
        }
        let reply = match rx.recv_timeout(COMMAND_WAIT) {
            Ok(reply) => reply?,
            Err(error) => {
                self.busy.store(false, Ordering::SeqCst);
                match error {
                    mpsc::RecvTimeoutError::Timeout if is_save => {
                        bail!("{}", engine::SAVE_TIMEOUT_MESSAGE)
                    }
                    mpsc::RecvTimeoutError::Timeout => bail!("Recorder did not finish the command"),
                    mpsc::RecvTimeoutError::Disconnected => {
                        bail!("Recorder stopped before replying")
                    }
                }
            }
        };
        if let Reply::Saved { result } | Reply::SessionSaved { result } = &reply {
            self.feedback.push(saved_notice(result));
            self.play_save_sound(crate::sound::Tone::Success);
        }
        Ok(reply)
    }

    /// The save/session-save confirmation tone, when the person left it enabled.
    fn play_save_sound(&self, tone: crate::sound::Tone) {
        if self.desktop.lock().is_ok_and(|status| status.save_sound) {
            crate::sound::play(tone);
        }
    }
}

#[cfg(windows)]
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn status_clear_pending(status: &Mutex<DesktopStatus>) {
    if let Ok(mut status) = status.lock() {
        status.shortcut_pending = false;
    }
}

fn shortcut_setup_failed(status: &mut DesktopStatus, detail: &str) {
    status.shortcut_pending = false;
    status.shortcut_error = Some(format!(
        "Could not register the save keys: {detail}. The saved key list was kept; try again or assign a key in Desktop shortcuts."
    ));
}

/// Only a replay buffer may be restored on controller start. A full session records until the
/// person presses Stop and is never resumed in the background.
fn can_auto_resume(settings: &CaptureSettings) -> bool {
    settings.mode == CaptureMode::Replay && settings.target_id != "portal"
}

/// The saved notice carries the clip's containing folder so a toast action can open it without
/// asking the library or guessing from the clip id.
fn saved_notice(result: &SaveResult) -> crate::desktop::Notice {
    let path = std::path::Path::new(&result.path);
    let title = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Replay".into());
    crate::desktop::Notice::Saved {
        title,
        seconds: result.duration_seconds,
        clip_id: result.clip_id.clone(),
        folder: path.parent().map(Path::to_path_buf),
    }
}

fn recording_defaults_reply(stored: laqtah_storage::settings::StoredSettings) -> Reply {
    Reply::RecordingDefaults {
        defaults: laqtah_contract::RecordingDefaults {
            capture: stored.capture(),
            auto_record: stored.auto_record,
            save_seconds: stored.save_seconds,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_rebinding_keeps_the_effective_key_and_clears_pending() {
        let mut status = DesktopStatus {
            shortcut_pending: true,
            shortcuts: vec![
                SaveShortcut::new("<Control>F8", None),
                SaveShortcut::new("<Control>F9", Some(30)),
            ],
            ..Default::default()
        };
        shortcut_setup_failed(&mut status, "Permission cancelled");
        assert_eq!(
            status.primary_shortcut().map(|shortcut| shortcut.trigger.as_str()),
            Some("<Control>F8")
        );
        assert_eq!(status.shortcuts.len(), 2);
        assert!(!status.shortcut_pending);
        assert!(status.shortcut_error.as_deref().unwrap().contains("Permission cancelled"));
    }

    #[test]
    fn a_source_level_only_changes_its_own_entry_and_defaults_to_full_volume() {
        let mut stored = laqtah_storage::settings::StoredSettings::default();
        stored.set_audio_volume("default_input", 60);
        stored.set_audio_volume("default_input", 90);
        stored.set_audio_volume("app:Game", 200);
        assert_eq!(stored.audio_volume("default_input"), 90);
        assert_eq!(stored.audio_volume("app:Game"), 150);
        assert_eq!(stored.audio_volume("default_output"), 100);
        assert_eq!(stored.capture().audio_volume("default_input"), 90);
    }

    /// A held slot is waited for over its whole window, then refused with the
    /// given message instead of a silent busy.
    #[test]
    fn a_busy_media_slot_waits_for_its_window_then_gives_up() {
        let slot = Mutex::new(());
        let held = slot.try_lock().unwrap();
        let started = std::time::Instant::now();
        let result = wait_for_media_slot(&slot, Duration::from_millis(120), "busy");
        assert!(result.is_err());
        assert!(started.elapsed() >= Duration::from_millis(120));
        drop(held);
    }

    /// A free slot is granted long before the window runs out.
    #[test]
    fn a_free_media_slot_is_granted_at_once() {
        let slot = Mutex::new(());
        let started = std::time::Instant::now();
        let held = wait_for_media_slot(&slot, Duration::from_secs(5), "busy").unwrap();
        assert!(started.elapsed() < Duration::from_secs(1));
        drop(held);
    }

    #[test]
    fn auto_resume_only_restores_a_replay_session() {
        let mut settings = CaptureSettings { target_id: "DP-2".into(), ..Default::default() };
        assert!(can_auto_resume(&settings));
        settings.target_id = "portal".into();
        assert!(!can_auto_resume(&settings), "portal capture needs a fresh user choice");
        settings.target_id = "DP-2".into();
        settings.mode = CaptureMode::Session;
        assert!(!can_auto_resume(&settings), "a full session must never resume itself");
    }

    #[test]
    fn a_saved_notice_carries_the_clip_folder_and_title() {
        let result = SaveResult {
            request_id: "test".into(),
            clip_id: "clip-1".into(),
            path: "/home/user/Videos/Laqtah/A Short Hike/Laqtah 2026-12-09 12-34.mp4".into(),
            duration_seconds: 48.2,
            requested_at_unix: 1,
            completed_at_unix: 2,
            audio_track_count: 3,
        };
        match saved_notice(&result) {
            crate::desktop::Notice::Saved { title, seconds, clip_id, folder } => {
                assert_eq!(title, "Laqtah 2026-12-09 12-34");
                assert_eq!(seconds, 48.2);
                assert_eq!(clip_id, "clip-1");
                assert_eq!(
                    folder.as_deref(),
                    Some(Path::new("/home/user/Videos/Laqtah/A Short Hike"))
                );
            }
            _ => panic!("a save result must become a saved notice"),
        }
    }
}
