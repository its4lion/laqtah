//! A short-lived microphone level meter for Settings → Audio.
//!
//! The meter is a controller-owned worker, not a capture source: it opens the selected input
//! through `parec` (PipeWire's PulseAudio compatibility), reads tiny mono PCM chunks and stores a
//! smoothed 0–100 level that [`MicMeter::poll`] can return without touching a process or a lock
//! that the worker holds while reading. The interface polls while the Audio page is open and no
//! recording runs; two seconds without a poll stop the child again, so a closed window or a
//! started capture never leaves a microphone capture behind.
//!
//! `parec` writes 8 kHz mono signed 16-bit PCM. The reader thread only computes the level; the
//! worker keeps ownership of the child so every restart, idle stop, pause and quit can kill and
//! reap it promptly.

use laqtah_media::process::bounded_output;
use std::{
    io::Read,
    process::{Child, ChildStdout, Command, Stdio},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// Stop the child after this long without an interface poll.
const IDLE_TIMEOUT: Duration = Duration::from_secs(2);
/// How often the worker checks for an idle/paused/id-changed child.
const WORKER_TICK: Duration = Duration::from_millis(20);
/// How long to wait for a retry after `parec` failed to start or exited.
const RETRY_AFTER: Duration = Duration::from_secs(1);
/// How long a pause waits for the worker to kill its child.
const PAUSE_WAIT: Duration = Duration::from_millis(600);
/// How long shutdown waits for the worker before detaching it.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(2);
/// `parec` sample rate: enough for a level meter, cheap enough to keep the controller light.
pub(crate) const SAMPLE_RATE: u32 = 8_000;
/// `parec` latency: the meter updates about every 50 ms.
pub(crate) const LATENCY_MS: u32 = 50;
/// Silence below this amplitude reads as 0.
const LEVEL_FLOOR_DB: f32 = -60.0;

type Spawner = dyn Fn(&str) -> std::io::Result<Child> + Send + Sync;

/// The controller's microphone meter. One instance lives for the controller's lifetime.
pub struct MicMeter {
    shared: Arc<Shared>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

struct Shared {
    /// Serializes poll/pause/shutdown so a poll cannot resume the meter while a capture is
    /// starting, and a pause cannot half-kill a child that a poll just requested.
    gate: Mutex<()>,
    requested: Mutex<Requested>,
    /// The latest smoothed level, ready for the controller request loop.
    level: AtomicU8,
    /// Why the meter is unavailable, when it is.
    reason: Mutex<Option<String>>,
    smoothing: Mutex<SmoothLevel>,
    paused: AtomicBool,
    closed: AtomicBool,
    child_alive: AtomicBool,
    worker_exited: AtomicBool,
}

struct Requested {
    id: String,
    /// Bumped on every device change so an old child is never mistaken for the new one.
    generation: u64,
    last_poll: Option<Instant>,
}

impl MicMeter {
    /// Starts the meter worker. It stays idle until the first poll.
    pub fn new() -> Self {
        Self::start(Arc::new(spawn_parec), IDLE_TIMEOUT)
    }

    fn start(spawn: Arc<Spawner>, idle: Duration) -> Self {
        let shared = Arc::new(Shared {
            gate: Mutex::new(()),
            requested: Mutex::new(Requested { id: String::new(), generation: 0, last_poll: None }),
            level: AtomicU8::new(0),
            reason: Mutex::new(None),
            smoothing: Mutex::new(SmoothLevel::default()),
            paused: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            child_alive: AtomicBool::new(false),
            worker_exited: AtomicBool::new(false),
        });
        let worker = {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("mic-meter".into())
                .spawn(move || run_worker(shared, spawn, idle))
                .ok()
        };
        if worker.is_none() {
            *shared.reason.lock().unwrap_or_else(PoisonError::into_inner) =
                Some("The microphone meter worker could not start.".into());
        }
        Self { shared, worker: Mutex::new(worker) }
    }

    /// Reports one live poll and returns the latest level and an unavailable reason.
    ///
    /// This only updates the requested id and reads two shared values; starting `parec`, reading
    /// PCM and killing the child all happen on the meter worker.
    pub fn poll(&self, id: &str) -> (u8, Option<String>) {
        {
            let _gate = self.shared.gate.lock().unwrap_or_else(PoisonError::into_inner);
            if self.shared.closed.load(Ordering::SeqCst) {
                return (0, Some("The microphone meter is closed.".into()));
            }
            {
                let mut requested =
                    self.shared.requested.lock().unwrap_or_else(PoisonError::into_inner);
                if requested.id != id {
                    requested.id.clear();
                    requested.id.push_str(id);
                    requested.generation = requested.generation.wrapping_add(1);
                    self.shared.level.store(0, Ordering::SeqCst);
                    *self.shared.smoothing.lock().unwrap_or_else(PoisonError::into_inner) =
                        SmoothLevel::default();
                    *self.shared.reason.lock().unwrap_or_else(PoisonError::into_inner) = None;
                }
                requested.last_poll = Some(Instant::now());
            }
            // A page reopened after a capture start resumes the same worker.
            self.shared.paused.store(false, Ordering::SeqCst);
        }
        let level = self.shared.level.load(Ordering::SeqCst);
        let reason = self.shared.reason.lock().unwrap_or_else(PoisonError::into_inner).clone();
        (level, reason)
    }

    /// Stops the child now, while keeping the worker ready for the next Audio-page visit.
    pub fn pause(&self) {
        let _gate = self.shared.gate.lock().unwrap_or_else(PoisonError::into_inner);
        self.shared.paused.store(true, Ordering::SeqCst);
        let deadline = Instant::now() + PAUSE_WAIT;
        while self.shared.child_alive.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.shared.level.store(0, Ordering::SeqCst);
    }

    /// Permanently stops the worker and its child. Idempotent.
    pub fn shutdown(&self) {
        {
            let _gate = self.shared.gate.lock().unwrap_or_else(PoisonError::into_inner);
            self.shared.closed.store(true, Ordering::SeqCst);
            self.shared.paused.store(true, Ordering::SeqCst);
        }
        let deadline = Instant::now() + SHUTDOWN_WAIT;
        while !self.shared.worker_exited.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        if let Some(worker) = self.worker.lock().unwrap_or_else(PoisonError::into_inner).take()
            && worker.is_finished()
        {
            let _ = worker.join();
        }
    }
}

impl Default for MicMeter {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for MicMeter {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_worker(shared: Arc<Shared>, spawn: Arc<Spawner>, idle: Duration) {
    let mut active: Option<RunningMeter> = None;
    let mut retry_at = Instant::now();
    loop {
        if shared.closed.load(Ordering::SeqCst) {
            drop(active.take());
            shared.child_alive.store(false, Ordering::SeqCst);
            shared.worker_exited.store(true, Ordering::SeqCst);
            return;
        }
        if shared.paused.load(Ordering::SeqCst) {
            drop(active.take());
            shared.child_alive.store(false, Ordering::SeqCst);
            shared.level.store(0, Ordering::SeqCst);
            std::thread::sleep(WORKER_TICK);
            continue;
        }
        let now = Instant::now();
        let (id, generation, last_poll) = {
            let requested = shared.requested.lock().unwrap_or_else(PoisonError::into_inner);
            (requested.id.clone(), requested.generation, requested.last_poll)
        };
        if last_poll.is_none_or(|at| now.saturating_duration_since(at) >= idle) {
            if active.take().is_some() {
                shared.child_alive.store(false, Ordering::SeqCst);
            }
            shared.level.store(0, Ordering::SeqCst);
            std::thread::sleep(WORKER_TICK);
            continue;
        }
        let matching = active
            .as_ref()
            .is_some_and(|running| running.id == id && running.generation == generation);
        if !matching {
            drop(active.take());
            shared.child_alive.store(false, Ordering::SeqCst);
            shared.level.store(0, Ordering::SeqCst);
            *shared.reason.lock().unwrap_or_else(PoisonError::into_inner) = None;
            *shared.smoothing.lock().unwrap_or_else(PoisonError::into_inner) =
                SmoothLevel::default();
            retry_at = now;
        }
        if active.is_none() && now >= retry_at {
            match spawn(&id) {
                Ok(child) => {
                    match RunningMeter::start(child, shared.clone(), id.clone(), generation) {
                        Ok(running) => {
                            active = Some(running);
                            shared.child_alive.store(true, Ordering::SeqCst);
                            *shared.reason.lock().unwrap_or_else(PoisonError::into_inner) = None;
                        }
                        Err(error) => {
                            *shared.reason.lock().unwrap_or_else(PoisonError::into_inner) =
                                Some(format!("The microphone test could not start: {error}"));
                            retry_at = now + RETRY_AFTER;
                        }
                    }
                }
                Err(error) => {
                    *shared.reason.lock().unwrap_or_else(PoisonError::into_inner) =
                        Some(format!("The microphone test could not start: {error}"));
                    retry_at = now + RETRY_AFTER;
                }
            }
        }
        let exited = active.as_mut().and_then(|running| match running.child.try_wait() {
            Ok(Some(status)) => Some((
                status.to_string(),
                running.errors.lock().map(|errors| errors.clone()).unwrap_or_default(),
            )),
            Ok(None) => None,
            Err(error) => Some((format!("{error}"), String::new())),
        });
        if let Some((status, detail)) = exited {
            drop(active.take());
            shared.child_alive.store(false, Ordering::SeqCst);
            shared.level.store(0, Ordering::SeqCst);
            let detail = detail.trim();
            let reason = if detail.is_empty() {
                format!("The microphone test stopped ({status}).")
            } else {
                format!("The microphone test stopped: {detail}")
            };
            *shared.reason.lock().unwrap_or_else(PoisonError::into_inner) = Some(reason);
            retry_at = now + RETRY_AFTER;
        }
        std::thread::sleep(WORKER_TICK);
    }
}

/// One live `parec` child and the two threads that drain it.
struct RunningMeter {
    id: String,
    generation: u64,
    child: Child,
    pcm_reader: Option<JoinHandle<()>>,
    error_reader: Option<JoinHandle<()>>,
    errors: Arc<Mutex<String>>,
}

impl RunningMeter {
    fn start(
        mut child: Child,
        shared: Arc<Shared>,
        id: String,
        generation: u64,
    ) -> Result<Self, String> {
        let stdout =
            child.stdout.take().ok_or_else(|| "parec did not expose its PCM output".to_string())?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| "parec did not expose its error output".to_string())?;
        let errors = Arc::new(Mutex::new(String::new()));
        let pcm_reader = match std::thread::Builder::new().name("mic-meter-pcm".into()).spawn({
            let shared = shared.clone();
            move || pump_pcm(stdout, shared)
        }) {
            Ok(reader) => reader,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error.to_string());
            }
        };
        let error_reader =
            match std::thread::Builder::new().name("mic-meter-stderr".into()).spawn({
                let errors = errors.clone();
                move || pump_errors(stderr, errors)
            }) {
                Ok(reader) => reader,
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = pcm_reader.join();
                    return Err(error.to_string());
                }
            };
        Ok(Self {
            id,
            generation,
            child,
            pcm_reader: Some(pcm_reader),
            error_reader: Some(error_reader),
            errors,
        })
    }
}

impl Drop for RunningMeter {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.pcm_reader.take() {
            let _ = reader.join();
        }
        if let Some(reader) = self.error_reader.take() {
            let _ = reader.join();
        }
    }
}

fn pump_pcm(mut stdout: ChildStdout, shared: Arc<Shared>) {
    let mut raw = [0u8; 4096];
    let mut samples = [0i16; 2048];
    loop {
        match stdout.read(&mut raw) {
            Ok(0) | Err(_) => return,
            Ok(count) => {
                let samples = samples_from_le(&raw[..count], &mut samples);
                if samples.is_empty() {
                    continue;
                }
                let mut smoothing = shared.smoothing.lock().unwrap_or_else(PoisonError::into_inner);
                let level = smoothing.update(samples);
                drop(smoothing);
                shared.level.store(level, Ordering::SeqCst);
            }
        }
    }
}

fn pump_errors(mut stderr: impl Read, errors: Arc<Mutex<String>>) {
    let mut raw = [0u8; 512];
    let mut text = String::new();
    loop {
        match stderr.read(&mut raw) {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                if text.len() < 1024 {
                    text.push_str(&String::from_utf8_lossy(&raw[..count]));
                }
            }
        }
    }
    let text = text.trim();
    if !text.is_empty()
        && let Ok(mut errors) = errors.lock()
    {
        *errors = text.to_string();
    }
}

/// Spawns the PipeWire/PulseAudio compatibility reader for one source.
fn spawn_parec(id: &str) -> std::io::Result<Child> {
    let mut command = Command::new("parec");
    command
        .args(["--format=s16le", "--channels=1"])
        .arg(format!("--rate={SAMPLE_RATE}"))
        .arg(format!("--latency-msec={LATENCY_MS}"));
    if let Some(device) = resolved_device(id) {
        command.arg(format!("--device={device}"));
    }
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()
}

/// The default input is resolved through `pactl`; a named source is used as-is.
///
/// When `pactl` is missing or has no default, `parec` is left to its own default input instead
/// of passing the synthetic `default_input` id as a device name.
fn resolved_device(id: &str) -> Option<String> {
    if id != "default_input" {
        return (!id.trim().is_empty()).then(|| id.to_string());
    }
    let output = bounded_output(Command::new("pactl").arg("get-default-source")).ok()?;
    if !output.status.success() {
        return None;
    }
    let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!name.is_empty()).then_some(name)
}

/// Parses little-endian signed 16-bit PCM, ignoring an incomplete trailing byte.
fn samples_from_le<'samples>(raw: &[u8], samples: &'samples mut [i16]) -> &'samples [i16] {
    let count = (raw.len() / 2).min(samples.len());
    for (sample, pair) in samples.iter_mut().zip(raw.chunks_exact(2)).take(count) {
        *sample = i16::from_le_bytes([pair[0], pair[1]]);
    }
    &samples[..count]
}

/// A combined peak and RMS amplitude in `0..=1`.
fn amplitude(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut peak = 0.0f32;
    let mut sum_squares = 0.0f64;
    for &sample in samples {
        let value = f32::from(sample) / 32768.0;
        peak = peak.max(value.abs());
        sum_squares += f64::from(value) * f64::from(value);
    }
    let rms = (sum_squares / samples.len() as f64).sqrt() as f32;
    (peak * 0.65 + rms * 0.35).clamp(0.0, 1.0)
}

/// Maps an amplitude to a meter value. -60 dBFS is 0 and full scale is 100.
fn level_for(amplitude: f32) -> f32 {
    if amplitude <= 0.0 {
        return 0.0;
    }
    let decibels = 20.0 * amplitude.min(1.0).log10();
    ((decibels - LEVEL_FLOOR_DB) / -LEVEL_FLOOR_DB * 100.0).clamp(0.0, 100.0)
}

/// Attack/release smoothing: peaks rise quickly and fall gently, like a physical meter.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct SmoothLevel {
    current: f32,
}

impl SmoothLevel {
    fn update(&mut self, samples: &[i16]) -> u8 {
        let target = level_for(amplitude(samples));
        let factor = if target > self.current { 0.65 } else { 0.12 };
        self.current += (target - self.current) * factor;
        self.current = self.current.clamp(0.0, 100.0);
        self.current.round() as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn little_endian_pcm_is_parsed_and_an_odd_tail_is_ignored() {
        let mut samples = [0i16; 8];
        let parsed = samples_from_le(&[0x00, 0x40, 0x00, 0xC0, 0xFF], &mut samples);
        assert_eq!(parsed, [16_384, -16_384]);
        assert!(samples_from_le(&[], &mut samples).is_empty());
    }

    #[test]
    fn the_level_combines_peak_and_rms_and_is_smoothed() {
        // A constant half-scale signal is -6 dBFS after peak/RMS, just below the top.
        let half = [16_384i16; 400];
        let mut meter = SmoothLevel::default();
        let first = meter.update(&half);
        assert!((45..=60).contains(&first), "first attack step: {first}");
        let mut value = first;
        for _ in 0..8 {
            value = meter.update(&half);
        }
        assert!(value > 85, "attack should approach the target: {value}");
        assert!(value <= 100);

        let after_silence = meter.update(&[0i16; 400]);
        assert!(after_silence < value, "release must fall");
        assert!(after_silence > 0, "release is gradual, not an instant jump");

        let full = [i16::MAX, i16::MIN].repeat(200);
        let mut hot = SmoothLevel::default();
        let mut top = 0;
        for _ in 0..30 {
            top = hot.update(&full);
        }
        assert_eq!(top, 100, "full scale is the top of the meter");
        assert_eq!(SmoothLevel::default().update(&[0i16; 400]), 0);
    }

    #[test]
    fn silence_and_tiny_signals_stay_at_the_bottom() {
        assert_eq!(level_for(0.0), 0.0);
        assert_eq!(level_for(0.0005), 0.0);
        assert!(level_for(1.0) >= 99.9);
    }

    /// A fake child proves idle stop, restart and device-change replacement without audio.
    #[test]
    fn the_worker_kills_the_child_after_idle_and_restarts_it_on_a_new_device() {
        use std::process::Stdio;
        use std::sync::Mutex as StdMutex;

        let pids = Arc::new(StdMutex::new(Vec::<u32>::new()));
        let spawn: Arc<Spawner> = {
            let pids = pids.clone();
            Arc::new(move |_id| {
                let child = Command::new("sleep")
                    .arg("30")
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()?;
                pids.lock().unwrap().push(child.id());
                Ok(child)
            })
        };
        let meter = MicMeter::start(spawn, Duration::from_millis(150));
        let (level, reason) = meter.poll("mic-one");
        assert_eq!(level, 0);
        assert!(reason.is_none(), "{reason:?}");
        wait_for("the first child", || pids.lock().unwrap().len() == 1);
        let first = pids.lock().unwrap()[0];
        assert!(process_is_alive(first));

        // No polls for longer than the idle window stop the child.
        wait_for("the idle stop", || !process_is_alive(first));

        // A later poll restarts it.
        let (level, reason) = meter.poll("mic-one");
        assert_eq!(level, 0);
        assert!(reason.is_none(), "{reason:?}");
        wait_for("the restarted child", || pids.lock().unwrap().len() == 2);
        let second = pids.lock().unwrap()[1];
        assert!(process_is_alive(second));

        // A different id replaces the old child instead of reusing it.
        meter.poll("mic-two");
        wait_for("the replacement child", || pids.lock().unwrap().len() == 3);
        wait_for("the replaced child to stop", || !process_is_alive(second));
        let third = pids.lock().unwrap()[2];
        assert!(process_is_alive(third));

        // Pausing for a capture start kills it too.
        meter.pause();
        wait_for("the paused child to stop", || !process_is_alive(third));
        meter.shutdown();
        assert!(!process_is_alive(pids.lock().unwrap()[2]));
    }

    fn wait_for(what: &str, condition: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !condition() {
            assert!(Instant::now() < deadline, "{what} did not happen in time");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn process_is_alive(pid: u32) -> bool {
        std::path::Path::new(&format!("/proc/{pid}")).exists()
    }
}
