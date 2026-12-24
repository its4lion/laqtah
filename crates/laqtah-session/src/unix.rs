//! Supervision of the GSR child process and the private IPC channel used to drive it.

use anyhow::{Context, Result, bail};
use laqtah_contract::{CaptureMode, ReplayStorage, VideoCodec, VideoEncoder};
use laqtah_ipc::ipc::GsrIpc;
use laqtah_storage::config::{CaptureConfig, Paths};
use laqtah_storage::storage;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The binary that runs the capture engine.
pub const GSR_BIN: &str = "gpu-screen-recorder";

/// Bound for one `save-replay` exchange. It stays below the controller's 300 s command wait so
/// the engine's specific timeout reaches the user instead of a generic busy error.
pub const SAVE_TIMEOUT: Duration = Duration::from_secs(240);

/// How long the engine gets to leave after its IPC stop request.
const STOP_WAIT: Duration = Duration::from_secs(15);

/// How long the engine gets between the group SIGTERM and the group SIGKILL.
const GROUP_TERM_GRACE: Duration = Duration::from_secs(2);

/// How long the group gets to disappear after SIGKILL.
const GROUP_KILL_GRACE: Duration = Duration::from_secs(2);

/// Poll interval while verifying a process group through `/proc`.
const GROUP_POLL_INTERVAL: Duration = Duration::from_millis(25);

/// A save may hold its socket connection until `SAVE_TIMEOUT`. A stop waits above that bound so
/// the session's safety net never tears the engine down while that save is still running.
const SAVE_STOP_WAIT: Duration = Duration::from_secs(270);

/// Saves that currently use an engine socket in this process, keyed by socket path.
///
/// The controller normally refuses a stop while a detached save owns the socket. This registry
/// is the session-level safety net for a stop that still races such a save: the save's own
/// socket exchange must finish before a process-group signal is allowed.
static ACTIVE_SAVES: LazyLock<(Mutex<HashMap<PathBuf, usize>>, Condvar)> =
    LazyLock::new(|| (Mutex::new(HashMap::new()), Condvar::new()));

/// Marks one `save-replay` exchange as active for the lifetime of the guard.
struct ActiveSaveGuard {
    socket_path: PathBuf,
}

impl Drop for ActiveSaveGuard {
    fn drop(&mut self) {
        let (active, changed) = &*ACTIVE_SAVES;
        let mut counts = active.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(count) = counts.get_mut(&self.socket_path) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                counts.remove(&self.socket_path);
            }
        }
        changed.notify_all();
    }
}

fn begin_save(socket_path: &Path) -> ActiveSaveGuard {
    let (active, _) = &*ACTIVE_SAVES;
    let mut counts = active.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    *counts.entry(socket_path.to_path_buf()).or_insert(0) += 1;
    ActiveSaveGuard { socket_path: socket_path.to_path_buf() }
}

#[cfg(test)]
fn active_save_count(socket_path: &Path) -> usize {
    let (active, _) = &*ACTIVE_SAVES;
    let counts = active.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    counts.get(socket_path).copied().unwrap_or(0)
}

fn wait_for_active_saves(socket_path: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    let (active, changed) = &*ACTIVE_SAVES;
    let mut counts = active.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    while counts.get(socket_path).copied().unwrap_or(0) > 0 {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return;
        }
        let (guard, _) = changed
            .wait_timeout(counts, remaining)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        counts = guard;
    }
}

/// An audio source that the engine can record.
#[derive(Debug, Clone)]
pub struct AudioDevice {
    /// The identifier that is passed to the `-a` option.
    pub id: String,
    /// The human readable name of the device.
    pub label: String,
}

/// Lists the audio sources the engine can record.
///
/// This is the discovery step the application needs to show selectable sources, and it is also
/// the mapping from a source id to the label that ends up in the saved track name.
pub fn list_audio_devices() -> Result<Vec<AudioDevice>> {
    let output =
        laqtah_media::process::bounded_output(Command::new(GSR_BIN).arg("--list-audio-devices"))
            .with_context(|| format!("failed to run {GSR_BIN} --list-audio-devices"))?;

    if !output.status.success() {
        bail!(
            "{GSR_BIN} --list-audio-devices failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }

    let mut devices = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((id, label)) = line.split_once('|') else {
            continue;
        };
        devices.push(AudioDevice { id: id.to_string(), label: label.to_string() });
    }
    Ok(devices)
}

/// Application names currently exposed by GSR/PipeWire. Never changes audio routing.
pub fn list_audio_applications() -> Result<Vec<String>> {
    let output = laqtah_media::process::bounded_output(
        Command::new(GSR_BIN).arg("--list-application-audio"),
    )?;
    if !output.status.success() {
        bail!("Application audio discovery requires a compatible GSR build and PipeWire");
    }
    Ok(parse_audio_applications(&String::from_utf8_lossy(&output.stdout)))
}

fn parse_audio_applications(text: &str) -> Vec<String> {
    let mut names: Vec<_> = text
        .lines()
        .map(str::trim)
        // `|` is GSR's mix operator, not a literal part of an application selector.
        .filter(|name| !name.is_empty() && !name.contains(['|', '\0']))
        .map(str::to_owned)
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    names
}

/// The outcome of a `save-replay` request.
#[derive(Debug, Clone)]
pub struct SaveOutcome {
    /// Path of the file the engine reported as saved.
    pub path: PathBuf,
    /// Time between sending the request and receiving the completion reply.
    pub reply_latency: Duration,
    /// The number of seconds that were requested, if any.
    pub requested_seconds: Option<u64>,
}

/// Memory usage of the supervised process, read from `/proc`.
#[derive(Debug, Clone, Copy)]
pub struct ProcessMemory {
    pub rss_kib: u64,
    pub peak_rss_kib: u64,
}

/// A running GSR replay session.
pub struct GsrProcess {
    child: Child,
    config: CaptureConfig,
    log_dir: PathBuf,
    /// Start time of the leader from `/proc`, used to recognise its process group safely.
    start_time: u64,
    /// True once the leader was reaped and its process group was cleaned up.
    finished: bool,
}

impl GsrProcess {
    /// Starts GSR with a private IPC socket and waits for the socket to appear.
    ///
    /// The config decides whether it fills a replay buffer or writes one session file.
    pub fn start(config: CaptureConfig) -> Result<Self> {
        Paths::create_private_dir(&Paths::runtime_dir()?)?;
        Paths::create_private_dir(
            config.socket_path.parent().context("the socket path has no parent directory")?,
        )?;
        // A record from a crashed controller is the only process group this start may signal.
        // The record's pid, start time, executable and socket all have to match first.
        reap_stale_session(own_process_group())?;
        // Never talk to an instance this process does not own. A live socket belongs to a
        // running session, a leftover socket file belongs to a session that died.
        if config.socket_path.exists() {
            if GsrIpc::connect(&config.socket_path, Duration::from_millis(500)).is_ok() {
                bail!(
                    "another capture session is already listening on {}",
                    config.socket_path.display()
                );
            }
            std::fs::remove_file(&config.socket_path).with_context(|| {
                format!("failed to remove the stale socket {}", config.socket_path.display())
            })?;
        }
        std::fs::create_dir_all(&config.output_dir)
            .with_context(|| format!("failed to create {}", config.output_dir.display()))?;

        let log_dir = Paths::state_dir()?.join("logs");
        std::fs::create_dir_all(&log_dir)
            .with_context(|| format!("failed to create {}", log_dir.display()))?;
        let stamp = unix_seconds();
        let stderr_log = log_dir.join(format!("gsr-{stamp}.log"));
        let stdout_log = log_dir.join(format!("gsr-{stamp}.out"));

        let stderr_file = std::fs::File::create(&stderr_log)
            .with_context(|| format!("failed to create {}", stderr_log.display()))?;
        let stdout_file = std::fs::File::create(&stdout_log)
            .with_context(|| format!("failed to create {}", stdout_log.display()))?;

        let mut command = Command::new(GSR_BIN);
        command
            .args(config.gsr_args())
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout_file))
            .stderr(Stdio::from(stderr_file));
        // A dedicated process group keeps a terminal interrupt from reaching the engine before
        // the controller has a chance to stop it cleanly.
        command.process_group(0);
        // The engine must not outlive the controller. Without this it is reparented to the
        // session manager after a crash and keeps the replay buffer and the socket alive.
        // The window between fork and this call is small, the parent is alive for it.
        unsafe {
            command.pre_exec(|| {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }

        let child = command.spawn().context("failed to start gpu-screen-recorder")?;
        // Construct the owner before any fallible step so Drop also cleans a failed record or
        // socket wait, not just a failed spawn.
        let mut process = Self { child, config, log_dir, start_time: 0, finished: false };

        let stat = read_process_stat(process.child.id()).with_context(|| {
            format!(
                "failed to read the process state of gpu-screen-recorder ({})",
                process.child.id()
            )
        })?;
        if stat.pgrp != process.child.id() {
            bail!(
                "gpu-screen-recorder started in process group {} instead of its own pid {}",
                stat.pgrp,
                process.child.id()
            );
        }
        process.start_time = stat.start_time;
        write_session_record(&SessionRecord {
            pid: process.child.id(),
            pgid: stat.pgrp,
            start_time: stat.start_time,
            socket_path: process.config.socket_path.clone(),
            executable: gsr_executable_path(),
        })?;

        process.wait_for_socket(Duration::from_secs(30))?;
        Ok(process)
    }

    /// Blocks until the IPC socket exists and the engine is still running.
    pub fn wait_for_socket(&mut self, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            // The child is checked first, a leftover socket of a dead instance must not be
            // mistaken for the socket of the engine that was started here.
            if self.child.try_wait()?.is_some() {
                bail!(
                    "gpu-screen-recorder exited before the ipc socket appeared: {}",
                    self.log_tail()
                );
            }
            if self.socket_path().exists() {
                // Give the engine a moment to finish setting the socket permissions.
                std::thread::sleep(Duration::from_millis(50));
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        bail!("timed out waiting for the gsr ipc socket at {}", self.socket_path().display());
    }

    pub fn socket_path(&self) -> &Path {
        &self.config.socket_path
    }

    /// The last lines of the engine log, used to explain a failed start.
    pub fn log_tail(&self) -> String {
        let Ok(entries) = std::fs::read_dir(&self.log_dir) else {
            return "the log directory is unreadable".to_string();
        };
        let mut newest: Option<(std::time::SystemTime, std::path::PathBuf)> = None;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|extension| extension != "log") {
                continue;
            }
            let modified = entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            if newest.as_ref().is_none_or(|(best, _)| modified > *best) {
                newest = Some((modified, path));
            }
        }
        let Some((_, path)) = newest else {
            return "no engine log was written".to_string();
        };
        let Ok(contents) = std::fs::read_to_string(&path) else {
            return "the engine log could not be read".to_string();
        };
        contents
            .lines()
            .rev()
            .take(5)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join(" | ")
    }

    /// The process id of the supervised engine.
    pub fn child_id(&self) -> u32 {
        self.child.id()
    }

    pub fn config(&self) -> &CaptureConfig {
        &self.config
    }

    pub fn log_dir(&self) -> &Path {
        &self.log_dir
    }

    /// The permission bits of the IPC socket, used to prove it is not world accessible.
    pub fn socket_mode(&self) -> Option<u32> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(self.socket_path())
            .ok()
            .map(|metadata| metadata.permissions().mode() & 0o777)
    }

    /// Resident and peak memory of the engine process.
    pub fn memory(&self) -> Option<ProcessMemory> {
        let status = std::fs::read_to_string(format!("/proc/{}/status", self.child.id())).ok()?;
        let mut rss_kib = None;
        let mut peak_rss_kib = None;
        for line in status.lines() {
            if let Some(value) = line.strip_prefix("VmRSS:") {
                rss_kib = value.split_whitespace().next().and_then(|value| value.parse().ok());
            } else if let Some(value) = line.strip_prefix("VmHWM:") {
                peak_rss_kib = value.split_whitespace().next().and_then(|value| value.parse().ok());
            }
        }
        // A process that already exited has no memory information, reporting zero would hide
        // that the engine is gone.
        Some(ProcessMemory { rss_kib: rss_kib?, peak_rss_kib: peak_rss_kib? })
    }

    /// Whether the supervised engine is still running.
    pub fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Opens the IPC connection to the running engine.
    pub fn connect(&self) -> Result<GsrIpc> {
        GsrIpc::connect(self.socket_path(), Duration::from_secs(10))
    }

    /// Saves the replay buffer and waits for the engine to confirm the file was written.
    pub fn save(&self, seconds: Option<u64>) -> Result<SaveOutcome> {
        let _active = begin_save(self.socket_path());
        let mut ipc = self.connect()?;
        let data = seconds.map(|seconds| json!({ "seconds": seconds }));
        let started = Instant::now();
        let reply = ipc.request("save-replay", data, SAVE_TIMEOUT)?;
        let reply_latency = started.elapsed();
        let path = reply.saved_path()?;
        Ok(SaveOutcome { path: PathBuf::from(path), reply_latency, requested_seconds: seconds })
    }

    /// Stops the engine through the documented IPC request and waits for the process to exit.
    pub fn stop(&mut self) -> Result<()> {
        self.cleanup(true)
    }

    fn cleanup(&mut self, use_ipc: bool) -> Result<()> {
        if self.finished {
            return Ok(());
        }

        // A detached save has its own socket connection. It must be allowed to finish before
        // any group signal can land, even if a caller raced a stop against it.
        wait_for_active_saves(self.socket_path(), SAVE_STOP_WAIT);

        if use_ipc && let Ok(mut ipc) = self.connect() {
            let _ = ipc.request("stop", None, Duration::from_secs(30));
        }

        // Give the documented stop request time to let GSR remove its socket and exit. Drop
        // uses a short wait because a failed start may not have a socket at all.
        let wait = if use_ipc { STOP_WAIT } else { Duration::from_millis(500) };
        let deadline = Instant::now() + wait;
        while Instant::now() < deadline {
            if self.child.try_wait()?.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }

        // The leader is reaped by the wait above or by `child.wait` below. Helpers that already
        // outlived it cannot be waited on, so the group is verified through `/proc`.
        let leader = self.child.id();
        let group =
            terminate_owned_process_group(leader, leader, own_process_group(), self.start_time);
        // Even when the group cannot be inspected, the exact leader must never leak.
        if self.child.try_wait()?.is_none() {
            let _ = self.child.kill();
        }
        let reaped = self.child.wait().context("failed to reap gpu-screen-recorder");

        let group_ok = group.is_ok();
        let clean = group_ok && reaped.is_ok();
        if clean {
            clear_session_record(leader);
        }
        self.finished = clean;

        group?;
        reaped?;
        Ok(())
    }
}

impl Drop for GsrProcess {
    fn drop(&mut self) {
        // Normal Stop already used IPC and cleaned the group. This is the safety net for a
        // failed start, a failed stop and a controller path that drops the session directly.
        if !self.finished {
            let _ = self.cleanup(false);
        }
    }
}

/// What one line of `/proc/<pid>/stat` says about a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProcessStat {
    pgrp: u32,
    start_time: u64,
    state: char,
}

/// Parses the fields the session needs from `/proc/<pid>/stat`.
///
/// The command name can contain spaces and parentheses, so only the fields after the final
/// `)` are split. After that closing parenthesis, `state` is field 3 and `starttime` is
/// field 22 of the documented stat record.
fn parse_process_stat(text: &str) -> Option<ProcessStat> {
    let command_end = text.rfind(')')?;
    let fields: Vec<_> = text.get(command_end + 1..)?.split_whitespace().collect();
    Some(ProcessStat {
        state: fields.first()?.chars().next()?,
        pgrp: fields.get(2)?.parse().ok()?,
        start_time: fields.get(19)?.parse().ok()?,
    })
}

fn read_process_stat(pid: u32) -> Option<ProcessStat> {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|text| parse_process_stat(&text))
}

fn read_process_cmdline(pid: u32) -> Option<Vec<u8>> {
    std::fs::read(format!("/proc/{pid}/cmdline")).ok()
}

/// Live (non-zombie) members of one process group, read from `/proc`.
///
/// `None` means `/proc` could not be inspected. An empty `Some` vector means the group no
/// longer has a live process.
fn process_group_members(pgid: u32) -> Option<Vec<ProcessStat>> {
    let entries = std::fs::read_dir("/proc").ok()?;
    let mut members = Vec::new();
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse::<u32>().ok()) else {
            continue;
        };
        let Some(stat) = read_process_stat(pid) else {
            continue;
        };
        if stat.pgrp == pgid && !matches!(stat.state, 'Z' | 'X' | 'x') {
            members.push(stat);
        }
    }
    Some(members)
}

fn own_process_group() -> u32 {
    // SAFETY: getpgrp takes no arguments and only returns this process's group id.
    u32::try_from(unsafe { libc::getpgrp() }).unwrap_or(0)
}

/// The only group this session may signal is the one created with `process_group(0)`.
fn group_is_owned(pgid: u32, leader_pid: u32, own_pgid: u32) -> bool {
    pgid > 1 && pgid == leader_pid && pgid != own_pgid
}

fn signal_process_group(pgid: u32, signal: libc::c_int) -> Result<()> {
    let Ok(pgid) = libc::pid_t::try_from(pgid) else {
        bail!("process group {pgid} does not fit in a pid");
    };
    // SAFETY: a negative pid addresses exactly the given process group, never one process.
    if unsafe { libc::kill(-pgid, signal) } == 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ESRCH) {
        return Ok(());
    }
    Err(error).with_context(|| format!("failed to signal process group {pgid}"))
}

fn wait_for_group_exit(pgid: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        match process_group_members(pgid) {
            Some(members) if members.is_empty() => return true,
            // Without `/proc` the kill itself is still the best available cleanup; never hang.
            None => return true,
            Some(_) => {}
        }
        if Instant::now() >= deadline {
            return process_group_members(pgid).is_some_and(|members| members.is_empty());
        }
        std::thread::sleep(GROUP_POLL_INTERVAL);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GroupCleanup {
    Skipped,
    AlreadyGone,
    Terminated,
    Killed,
}

/// SIGTERMs then SIGKILLs a session group and verifies its members through `/proc`.
///
/// The guard rejects every group that was not created as this session's own group: the group
/// id has to equal the leader pid and must not be the controller's own process group. Members
/// older than the leader are also refused, which protects against a reused group id.
fn terminate_owned_process_group(
    pgid: u32,
    leader_pid: u32,
    own_pgid: u32,
    leader_start_time: u64,
) -> Result<GroupCleanup> {
    if !group_is_owned(pgid, leader_pid, own_pgid) {
        return Ok(GroupCleanup::Skipped);
    }
    let Some(members) = process_group_members(pgid) else {
        return Ok(GroupCleanup::Skipped);
    };
    if members.is_empty() {
        return Ok(GroupCleanup::AlreadyGone);
    }
    if members.iter().any(|member| member.start_time < leader_start_time) {
        bail!(
            "refusing to signal process group {pgid}: it contains a process older than this capture session"
        );
    }

    signal_process_group(pgid, libc::SIGTERM)?;
    if wait_for_group_exit(pgid, GROUP_TERM_GRACE) {
        return Ok(GroupCleanup::Terminated);
    }

    signal_process_group(pgid, libc::SIGKILL)?;
    if wait_for_group_exit(pgid, GROUP_KILL_GRACE) {
        return Ok(GroupCleanup::Killed);
    }
    bail!("process group {pgid} still has live processes after SIGKILL")
}

fn executable_matches(argument: &Path, executable: &Path) -> bool {
    argument == executable
        || (argument.file_name().is_some() && argument.file_name() == executable.file_name())
}

fn cmdline_matches(cmdline: &[u8], executable: &Path, socket_path: &Path) -> bool {
    let mut executable_found = false;
    let mut socket_found = false;
    for argument in cmdline.split(|byte| *byte == 0).filter(|argument| !argument.is_empty()) {
        let argument = Path::new(OsStr::from_bytes(argument));
        executable_found |= executable_matches(argument, executable);
        socket_found |= argument == socket_path;
    }
    executable_found && socket_found
}

fn gsr_executable_path() -> PathBuf {
    if GSR_BIN.contains('/') {
        return PathBuf::from(GSR_BIN);
    }
    if let Some(path) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&path) {
            let candidate = directory.join(GSR_BIN);
            if candidate.is_file() {
                // Keep the path that names the executable. Resolving a symlink here would lose
                // the argv[0] basename the next start has to compare against.
                return candidate;
            }
        }
    }
    PathBuf::from(GSR_BIN)
}

/// The private record that lets the next start find a session a crashed controller left behind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SessionRecord {
    pid: u32,
    pgid: u32,
    start_time: u64,
    socket_path: PathBuf,
    executable: PathBuf,
}

fn session_record_path() -> Result<PathBuf> {
    Ok(Paths::runtime_dir()?.join("gsr-session.json"))
}

fn write_session_record(record: &SessionRecord) -> Result<()> {
    let path = session_record_path()?;
    Paths::create_private_dir(
        path.parent().context("the session record has no parent directory")?,
    )?;
    storage::write_json(&path, record)
        .with_context(|| format!("failed to write {}", path.display()))
}

fn clear_session_record(pid: u32) {
    let Ok(path) = session_record_path() else {
        return;
    };
    if !path.exists() {
        return;
    }
    let owned =
        storage::read_json::<SessionRecord>(&path).map(|record| record.pid == pid).unwrap_or(true);
    if owned {
        let _ = std::fs::remove_file(&path);
    }
}

/// Pure decision used before a recorded process group is signalled.
fn session_record_is_live(
    record: &SessionRecord,
    stat: Option<&ProcessStat>,
    cmdline: Option<&[u8]>,
    own_pgid: u32,
) -> bool {
    if !group_is_owned(record.pgid, record.pid, own_pgid) {
        return false;
    }
    let Some(stat) = stat else {
        return false;
    };
    // The start time is the pid-reuse guard. The group and argv checks make sure this is still
    // the executable and socket the record describes, not an unrelated process with that pid.
    stat.pgrp == record.pgid
        && !matches!(stat.state, 'Z' | 'X' | 'x')
        && stat.start_time == record.start_time
        && cmdline.is_some_and(|cmdline| {
            cmdline_matches(cmdline, &record.executable, &record.socket_path)
        })
}

/// Stops the group a crashed controller recorded, but only when every recorded detail still
/// matches. A mismatch is never a licence to signal a process this start did not create.
fn reap_stale_session(own_pgid: u32) -> Result<()> {
    reap_stale_session_at(&session_record_path()?, own_pgid)
}

fn reap_stale_session_at(path: &Path, own_pgid: u32) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let record = match storage::read_json::<SessionRecord>(path) {
        Ok(record) => record,
        Err(_) => {
            // A truncated or edited record is not evidence of a session we may kill.
            std::fs::remove_file(path)
                .with_context(|| format!("failed to remove {}", path.display()))?;
            return Ok(());
        }
    };

    let stat = read_process_stat(record.pid);
    let cmdline = read_process_cmdline(record.pid);
    if session_record_is_live(&record, stat.as_ref(), cmdline.as_deref(), own_pgid) {
        terminate_owned_process_group(record.pgid, record.pid, own_pgid, record.start_time)
            .with_context(|| format!("failed to stop the stale capture engine {}", record.pid))?;
    }

    std::fs::remove_file(path).with_context(|| format!("failed to remove {}", path.display()))?;
    Ok(())
}

/// State of a capture session that is shared between CLI invocations.
#[derive(Debug, Clone)]
pub struct SessionState {
    pub pid: u32,
    pub socket_path: PathBuf,
    pub started_at_unix: u64,
    pub config: CaptureConfig,
}

impl SessionState {
    fn to_json(&self) -> Value {
        json!({
            "pid": self.pid,
            "socket": self.socket_path.display().to_string(),
            "started_at_unix": self.started_at_unix,
            "config": {
                "capture_target": self.config.capture_target,
                "mode": self.config.mode.as_str(),
                "restore_portal_session": self.config.restore_portal_session,
                "width": self.config.width,
                "height": self.config.height,
                "fps": self.config.fps,
                "codec": self.config.codec.gsr_token(),
                "encoder": self.config.encoder.gsr_token(),
                "replay_seconds": self.config.replay_seconds,
                "replay_storage": self.config.replay_storage.as_str(),
                "video_bitrate_kbps": self.config.video_bitrate_kbps,
                "audio_bitrate_kbps": self.config.audio_bitrate_kbps,
                "audio_sources": self.config.audio_sources,
                "container": self.config.container,
                "audio_codec": self.config.audio_codec,
                "output_dir": self.config.output_dir.display().to_string(),
                "session_output_path": self.config.session_output_path.display().to_string(),
            }
        })
    }

    fn from_json(value: &Value) -> Result<Self> {
        let config = value.get("config").context("the capture state has no config section")?;
        let audio_sources = config
            .get("audio_sources")
            .and_then(Value::as_array)
            .map(|values| {
                values.iter().filter_map(Value::as_str).map(ToString::to_string).collect()
            })
            .unwrap_or_default();
        Ok(Self {
            pid: value.get("pid").and_then(Value::as_u64).unwrap_or(0) as u32,
            socket_path: PathBuf::from(
                value
                    .get("socket")
                    .and_then(Value::as_str)
                    .context("the capture state has no socket path")?,
            ),
            started_at_unix: value.get("started_at_unix").and_then(Value::as_u64).unwrap_or(0),
            config: CaptureConfig {
                capture_target: config
                    .get("capture_target")
                    .and_then(Value::as_str)
                    .unwrap_or("DP-2")
                    .to_string(),
                mode: config
                    .get("mode")
                    .and_then(Value::as_str)
                    .and_then(CaptureMode::from_token)
                    .unwrap_or(CaptureMode::Replay),
                restore_portal_session: config
                    .get("restore_portal_session")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                width: config.get("width").and_then(Value::as_u64).unwrap_or(1920) as u32,
                height: config.get("height").and_then(Value::as_u64).unwrap_or(720) as u32,
                fps: config.get("fps").and_then(Value::as_u64).unwrap_or(30) as u32,
                codec: config
                    .get("codec")
                    .and_then(Value::as_str)
                    .and_then(VideoCodec::from_gsr_token)
                    .unwrap_or_default(),
                encoder: config
                    .get("encoder")
                    .and_then(Value::as_str)
                    .and_then(VideoEncoder::from_gsr_token)
                    .unwrap_or_default(),
                replay_seconds: config.get("replay_seconds").and_then(Value::as_u64).unwrap_or(300)
                    as u32,
                replay_storage: config
                    .get("replay_storage")
                    .and_then(Value::as_str)
                    .and_then(ReplayStorage::from_token)
                    .unwrap_or(ReplayStorage::Ram),
                video_bitrate_kbps: config
                    .get("video_bitrate_kbps")
                    .and_then(Value::as_u64)
                    .unwrap_or(15_000) as u32,
                audio_bitrate_kbps: config
                    .get("audio_bitrate_kbps")
                    .and_then(Value::as_u64)
                    .unwrap_or(160) as u32,
                audio_sources,
                container: config
                    .get("container")
                    .and_then(Value::as_str)
                    .unwrap_or("mp4")
                    .to_string(),
                audio_codec: config
                    .get("audio_codec")
                    .and_then(Value::as_str)
                    .unwrap_or("aac")
                    .to_string(),
                output_dir: PathBuf::from(
                    config.get("output_dir").and_then(Value::as_str).unwrap_or(""),
                ),
                session_output_path: PathBuf::from(
                    config.get("session_output_path").and_then(Value::as_str).unwrap_or(""),
                ),
                socket_path: PathBuf::from(
                    value
                        .get("socket")
                        .and_then(Value::as_str)
                        .context("the capture state has no socket path")?,
                ),
            },
        })
    }
}

/// Path of the file that holds the state of the running capture session.
pub fn state_file_path() -> Result<PathBuf> {
    Ok(Paths::runtime_dir()?.join("session.json"))
}

/// Writes the state of the running capture session.
pub fn write_state(state: &SessionState) -> Result<()> {
    let path = state_file_path()?;
    Paths::create_private_dir(path.parent().context("the state file has no parent directory")?)?;
    let mut file = std::fs::File::create(&path)
        .with_context(|| format!("failed to create {}", path.display()))?;
    file.write_all(state.to_json().to_string().as_bytes())?;
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = file.metadata()?.permissions();
    permissions.set_mode(0o600);
    file.set_permissions(permissions)?;
    Ok(())
}

/// Reads the state of the running capture session.
pub fn read_state() -> Result<SessionState> {
    let path = state_file_path()?;
    let contents = std::fs::read_to_string(&path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    let value: Value = serde_json::from_str(&contents)
        .with_context(|| format!("failed to parse {}", path.display()))?;
    SessionState::from_json(&value)
}

/// Removes the state file of the capture session.
pub fn clear_state() -> Result<()> {
    let path = state_file_path()?;
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    Ok(())
}

/// Whether a process with this id is still running.
pub fn process_is_running(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

/// Saves the replay through an already running session.
pub fn save_via_socket(socket_path: &Path, seconds: Option<u64>) -> Result<SaveOutcome> {
    let _active = begin_save(socket_path);
    let mut ipc = GsrIpc::connect(socket_path, Duration::from_secs(10))?;
    let data = seconds.map(|seconds| json!({ "seconds": seconds }));
    let started = Instant::now();
    let reply = ipc.request("save-replay", data, SAVE_TIMEOUT)?;
    let reply_latency = started.elapsed();
    let path = reply.saved_path()?;
    Ok(SaveOutcome { path: PathBuf::from(path), reply_latency, requested_seconds: seconds })
}

/// Stops a running session through the documented IPC request.
pub fn stop_via_socket(socket_path: &Path) -> Result<()> {
    let mut ipc = GsrIpc::connect(socket_path, Duration::from_secs(10))?;
    ipc.request("stop", None, Duration::from_secs(30))?;
    Ok(())
}

/// Seconds since the unix epoch.
pub fn unix_seconds() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|duration| duration.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;

    #[test]
    fn application_names_are_literal_deduplicated_and_not_mix_expressions() {
        assert_eq!(
            super::parse_audio_applications(
                " Discord\ndiscord\nWEBRTC VoiceEngine\n\napp|default_input\n"
            ),
            ["Discord", "WEBRTC VoiceEngine"]
        );
    }

    #[test]
    fn the_session_state_round_trips_the_resolved_replay_storage() {
        let config =
            CaptureConfig { replay_storage: ReplayStorage::Disk, ..CaptureConfig::default() };
        let state = SessionState {
            pid: 42,
            socket_path: PathBuf::from("/tmp/laqtah-test.sock"),
            started_at_unix: 7,
            config,
        };
        let restored = SessionState::from_json(&state.to_json()).unwrap();
        assert_eq!(restored.config.replay_storage, ReplayStorage::Disk);
    }

    #[test]
    fn the_session_state_round_trips_a_full_session_mode_and_file() {
        let config = CaptureConfig {
            mode: CaptureMode::Session,
            session_output_path: PathBuf::from("/tmp/laqtah-inbox/session-abc.mkv"),
            ..CaptureConfig::default()
        };
        let state = SessionState {
            pid: 42,
            socket_path: PathBuf::from("/tmp/laqtah-test.sock"),
            started_at_unix: 7,
            config,
        };
        let restored = SessionState::from_json(&state.to_json()).unwrap();
        assert_eq!(restored.config.mode, CaptureMode::Session);
        assert_eq!(
            restored.config.session_output_path,
            PathBuf::from("/tmp/laqtah-inbox/session-abc.mkv")
        );
    }

    fn test_record() -> SessionRecord {
        SessionRecord {
            pid: 4242,
            pgid: 4242,
            start_time: 100,
            socket_path: PathBuf::from("/run/user/1000/laqtah/gsr.sock"),
            executable: PathBuf::from("/usr/bin/gpu-screen-recorder"),
        }
    }

    const TEST_CMDLINE: &[u8] =
        b"gpu-screen-recorder\0-w\0DP-2\0-ipc\0/run/user/1000/laqtah/gsr.sock\0";

    #[test]
    fn process_stat_parsing_handles_spaces_and_parentheses_in_the_command() {
        let stat = "4242 (gpu screen (recorder)) S 1 4242 4242 0 -1 4194560 100 0 0 0 1 2 3 4 5 6 7 8 1000 0 0";
        assert_eq!(
            parse_process_stat(stat),
            Some(ProcessStat { pgrp: 4242, start_time: 1000, state: 'S' })
        );
        assert_eq!(parse_process_stat("not a stat line"), None);
    }

    #[test]
    fn a_session_record_only_matches_its_own_live_process() {
        let record = test_record();
        let live = ProcessStat { pgrp: 4242, start_time: 100, state: 'S' };
        assert!(session_record_is_live(&record, Some(&live), Some(TEST_CMDLINE), 9000));

        // A bare argv[0] still names the same executable.
        let bare = b"gpu-screen-recorder\0-ipc\0/run/user/1000/laqtah/gsr.sock\0";
        assert!(session_record_is_live(&record, Some(&live), Some(bare), 9000));

        // The same pid after a restart has a different start time.
        let reused = ProcessStat { start_time: 101, ..live };
        assert!(!session_record_is_live(&record, Some(&reused), Some(TEST_CMDLINE), 9000));

        // A pid that moved to another process group is not the recorded session.
        let moved = ProcessStat { pgrp: 4243, ..live };
        assert!(!session_record_is_live(&record, Some(&moved), Some(TEST_CMDLINE), 9000));

        // A dead pid is stale, not live.
        let zombie = ProcessStat { state: 'Z', ..live };
        assert!(!session_record_is_live(&record, Some(&zombie), Some(TEST_CMDLINE), 9000));
        assert!(!session_record_is_live(&record, None, Some(TEST_CMDLINE), 9000));

        // Both the executable and the exact socket must appear in argv.
        assert!(!session_record_is_live(
            &record,
            Some(&live),
            Some(b"gpu-screen-recorder\0-ipc\0/run/user/1000/laqtah/other.sock\0"),
            9000
        ));
        assert!(!session_record_is_live(
            &record,
            Some(&live),
            Some(b"ffmpeg\0-ipc\0/run/user/1000/laqtah/gsr.sock\0"),
            9000
        ));
    }

    #[test]
    fn a_session_record_never_signals_the_controllers_own_group() {
        let record = test_record();
        let live = ProcessStat { pgrp: 4242, start_time: 100, state: 'S' };
        assert!(!session_record_is_live(&record, Some(&live), Some(TEST_CMDLINE), 4242));
    }

    #[test]
    fn group_cleanup_requires_the_engines_own_non_controller_group() {
        assert!(group_is_owned(4242, 4242, 9000));
        assert!(!group_is_owned(4242, 9000, 4242));
        assert!(!group_is_owned(4242, 4243, 9000));
        assert!(!group_is_owned(0, 0, 9000));
        assert!(!group_is_owned(1, 1, 9000));
        assert!(!group_is_owned(4242, 4242, 4242));
    }

    #[test]
    fn active_save_guards_are_counted_per_socket_and_released() {
        let socket = PathBuf::from("/tmp/laqtah-session-active-save-test.sock");
        assert_eq!(active_save_count(&socket), 0);
        {
            let _first = begin_save(&socket);
            let _second = begin_save(&socket);
            assert_eq!(active_save_count(&socket), 2);
        }
        assert_eq!(active_save_count(&socket), 0);
        // Waiting without a registered save is immediate.
        wait_for_active_saves(&socket, Duration::from_millis(1));
    }

    struct GroupKillGuard {
        pgid: u32,
    }

    impl Drop for GroupKillGuard {
        fn drop(&mut self) {
            let _ = signal_process_group(self.pgid, libc::SIGKILL);
        }
    }

    fn wait_until(mut check: impl FnMut() -> bool, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while !check() {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }

    #[test]
    fn group_cleanup_removes_a_leader_and_its_orphaned_helper() {
        if read_process_stat(std::process::id()).is_none() {
            eprintln!("skipping the process-group test: /proc is unavailable");
            return;
        }

        let root = std::env::temp_dir().join(format!(
            "laqtah-session-group-{}-{}",
            std::process::id(),
            unix_seconds()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let helper_file = root.join("helper.pid");

        let mut command = Command::new("sh");
        command
            .args(["-c", &format!("sleep 30 & echo $! > '{}'; wait", helper_file.display())])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command.process_group(0);
        let mut leader = command.spawn().unwrap();
        let leader_pid = leader.id();
        let _guard = GroupKillGuard { pgid: leader_pid };

        let stat = read_process_stat(leader_pid).unwrap();
        assert_eq!(stat.pgrp, leader_pid);
        assert!(
            wait_until(|| helper_file.exists(), Duration::from_secs(3)),
            "the shell did not start its helper"
        );
        let helper_pid: u32 =
            std::fs::read_to_string(&helper_file).unwrap().trim().parse().unwrap();
        assert!(wait_until(|| read_process_stat(helper_pid).is_some(), Duration::from_secs(3)));

        let cleanup = terminate_owned_process_group(
            leader_pid,
            leader_pid,
            own_process_group(),
            stat.start_time,
        )
        .unwrap();
        assert!(matches!(cleanup, GroupCleanup::Terminated | GroupCleanup::Killed));

        let status = leader.wait().unwrap();
        assert!(
            status
                .signal()
                .is_some_and(|signal| signal == libc::SIGTERM || signal == libc::SIGKILL),
            "the group leader survived: {status:?}"
        );
        assert!(
            wait_until(
                || read_process_stat(helper_pid)
                    .is_none_or(|stat| matches!(stat.state, 'Z' | 'X' | 'x')),
                Duration::from_secs(3)
            ),
            "the helper survived its process group cleanup"
        );
        assert!(process_group_members(leader_pid).is_some_and(|members| members.is_empty()));

        let _ = std::fs::remove_dir_all(&root);
    }

    fn spawn_fake_engine_leader(socket: &Path) -> Child {
        let mut command = Command::new("sh");
        command
            .args(["-c", "sleep 30 & wait"])
            .arg(socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command.process_group(0);
        command.spawn().unwrap()
    }

    #[test]
    fn a_stale_record_leaves_a_mismatched_group_alone_and_reaps_a_matching_one() {
        if read_process_stat(std::process::id()).is_none() {
            eprintln!("skipping the stale-record test: /proc is unavailable");
            return;
        }

        let root = std::env::temp_dir().join(format!(
            "laqtah-session-record-{}-{}",
            std::process::id(),
            unix_seconds()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let socket = root.join("gsr.sock");
        let record_path = root.join("gsr-session.json");

        {
            // The pid, group and argv are plausible, but the start time says this is not the
            // recorded process. The reaper must only remove the record, never signal it.
            let mut stale = spawn_fake_engine_leader(&socket);
            let pid = stale.id();
            let _guard = GroupKillGuard { pgid: pid };
            let stat = read_process_stat(pid).unwrap();
            storage::write_json(
                &record_path,
                &SessionRecord {
                    pid,
                    pgid: pid,
                    start_time: stat.start_time + 1,
                    socket_path: socket.clone(),
                    executable: PathBuf::from("sh"),
                },
            )
            .unwrap();

            reap_stale_session_at(&record_path, own_process_group()).unwrap();
            assert!(
                read_process_stat(pid).is_some_and(|stat| !matches!(stat.state, 'Z' | 'X' | 'x'))
            );
            assert!(!record_path.exists(), "the stale record was not removed");

            let _ = signal_process_group(pid, libc::SIGKILL);
            let _ = stale.wait();
            assert!(wait_until(
                || process_group_members(pid).is_some_and(|members| members.is_empty()),
                Duration::from_secs(3)
            ));
        }

        {
            // Every recorded field matches, so this is the crashed session's own group.
            let mut live = spawn_fake_engine_leader(&socket);
            let pid = live.id();
            let _guard = GroupKillGuard { pgid: pid };
            let stat = read_process_stat(pid).unwrap();
            storage::write_json(
                &record_path,
                &SessionRecord {
                    pid,
                    pgid: pid,
                    start_time: stat.start_time,
                    socket_path: socket.clone(),
                    executable: PathBuf::from("sh"),
                },
            )
            .unwrap();

            reap_stale_session_at(&record_path, own_process_group()).unwrap();
            assert!(!record_path.exists(), "the reaped record was not removed");
            assert!(live.wait().unwrap().signal().is_some(), "the recorded group was not killed");
            assert!(process_group_members(pid).is_some_and(|members| members.is_empty()));
        }

        let _ = std::fs::remove_dir_all(&root);
    }
}
