//! A short-lived WASAPI microphone level meter for Settings → Audio.
//!
//! The meter opens the selected capture endpoint only while the Audio page polls it. A worker
//! thread owns the apartment-bound WASAPI objects; [`MicMeter::poll`] reads a shared atomic
//! level and never touches COM. Two seconds without a poll stop the client again, so a closed
//! window or a capture start cannot leave a microphone stream open.
//!
//! Only the selected device is opened. The default input is resolved at each open, and a named
//! endpoint id is used as-is. An unsupported id or a failed activation is reported as an
//! unavailable meter; there is no silent fallback to another microphone.

use crate::mic_meter_level::SmoothLevel;
use anyhow::{Context, Result, bail};
use std::ffi::c_void;
use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicBool, AtomicU8, Ordering},
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, IAudioCaptureClient, IAudioClient,
    IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, eCapture,
    eConsole,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::core::{GUID, PCWSTR};

/// Stop the client after this long without an interface poll.
const IDLE_TIMEOUT: Duration = Duration::from_secs(2);
/// How often the worker checks for an idle/paused/id-changed client.
const WORKER_TICK: Duration = Duration::from_millis(20);
/// How long to wait for a retry after a device could not be opened.
const RETRY_AFTER: Duration = Duration::from_secs(1);
/// How long a pause waits for the worker to stop its client.
const PAUSE_WAIT: Duration = Duration::from_millis(600);
/// How long shutdown waits for the worker before detaching it.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(2);
/// Shared-mode buffer requested for the meter, in 100 ns units (20 ms).
const BUFFER_DURATION: i64 = 200_000;
/// Maximum packets read in one worker tick; keeps a stalled client bounded.
const MAX_PACKETS: usize = 64;
/// Maximum frames converted from one packet. The rest of the packet still releases normally.
const MAX_FRAMES: usize = 4096;

const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xfffe;
const KSDATAFORMAT_SUBTYPE_PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
    GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

type Spawner = dyn Fn(&str) -> Result<MeterDevice> + Send + Sync;

/// The controller's microphone meter. One instance lives for the controller's lifetime.
pub struct MicMeter {
    shared: Arc<Shared>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

struct Shared {
    /// Serializes poll/pause/shutdown around the requested-id transition.
    gate: Mutex<()>,
    requested: Mutex<Requested>,
    /// The latest smoothed level, ready for the controller request loop.
    level: AtomicU8,
    /// Why the meter is unavailable, when it is.
    reason: Mutex<Option<String>>,
    smoothing: Mutex<SmoothLevel>,
    paused: AtomicBool,
    closed: AtomicBool,
    device_alive: AtomicBool,
    worker_exited: AtomicBool,
}

struct Requested {
    id: String,
    /// Bumped on every device change so an old client is never mistaken for the new one.
    generation: u64,
    last_poll: Option<Instant>,
}

impl MicMeter {
    /// Starts the meter worker. It stays idle until the first poll.
    pub fn new() -> Self {
        let spawn: Arc<Spawner> = Arc::new(MeterDevice::open);
        Self::start(spawn, IDLE_TIMEOUT)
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
            device_alive: AtomicBool::new(false),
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
            self.shared.paused.store(false, Ordering::SeqCst);
        }
        let level = self.shared.level.load(Ordering::SeqCst);
        let reason = self.shared.reason.lock().unwrap_or_else(PoisonError::into_inner).clone();
        (level, reason)
    }

    /// Stops the WASAPI client now, while keeping the worker ready for the next visit.
    pub fn pause(&self) {
        let _gate = self.shared.gate.lock().unwrap_or_else(PoisonError::into_inner);
        self.shared.paused.store(true, Ordering::SeqCst);
        let deadline = Instant::now() + PAUSE_WAIT;
        while self.shared.device_alive.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.shared.level.store(0, Ordering::SeqCst);
    }

    /// Permanently stops the worker and its client. Idempotent.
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
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok();
    let mut active: Option<MeterDevice> = None;
    let mut retry_at = Instant::now();
    loop {
        if shared.closed.load(Ordering::SeqCst) {
            drop(active.take());
            shared.device_alive.store(false, Ordering::SeqCst);
            shared.worker_exited.store(true, Ordering::SeqCst);
            return;
        }
        if shared.paused.load(Ordering::SeqCst) {
            drop(active.take());
            shared.device_alive.store(false, Ordering::SeqCst);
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
                shared.device_alive.store(false, Ordering::SeqCst);
            }
            shared.level.store(0, Ordering::SeqCst);
            std::thread::sleep(WORKER_TICK);
            continue;
        }
        let matching = active
            .as_ref()
            .is_some_and(|device| device.id == id && device.generation == generation);
        if !matching {
            drop(active.take());
            shared.device_alive.store(false, Ordering::SeqCst);
            shared.level.store(0, Ordering::SeqCst);
            *shared.reason.lock().unwrap_or_else(PoisonError::into_inner) = None;
            *shared.smoothing.lock().unwrap_or_else(PoisonError::into_inner) =
                SmoothLevel::default();
            retry_at = now;
        }
        if active.is_none() && now >= retry_at {
            match spawn(&id) {
                Ok(mut device) => {
                    device.generation = generation;
                    active = Some(device);
                    shared.device_alive.store(true, Ordering::SeqCst);
                    *shared.reason.lock().unwrap_or_else(PoisonError::into_inner) = None;
                }
                Err(error) => {
                    *shared.reason.lock().unwrap_or_else(PoisonError::into_inner) =
                        Some(format!("The microphone test could not start: {error:#}"));
                    retry_at = now + RETRY_AFTER;
                }
            }
        }
        let failure = active.as_mut().and_then(|device| device.read(&shared).err());
        if let Some(error) = failure {
            drop(active.take());
            shared.device_alive.store(false, Ordering::SeqCst);
            shared.level.store(0, Ordering::SeqCst);
            *shared.reason.lock().unwrap_or_else(PoisonError::into_inner) =
                Some(format!("The microphone test stopped: {error:#}"));
            retry_at = now + RETRY_AFTER;
        }
        std::thread::sleep(WORKER_TICK);
    }
}

struct MeterDevice {
    id: String,
    generation: u64,
    client: IAudioClient,
    capture: IAudioCaptureClient,
    format: PcmFormat,
}

impl MeterDevice {
    /// Opens exactly the selected microphone endpoint. No other device is substituted.
    fn open(id: &str) -> Result<Self> {
        let spec = SourceSpec::parse(id)?;
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
                .context("WASAPI device enumeration is unavailable")?;
        let device = match &spec {
            SourceSpec::DefaultInput => unsafe {
                enumerator.GetDefaultAudioEndpoint(eCapture, eConsole)
            }
            .context("No default microphone is available")?,
            SourceSpec::Endpoint(endpoint) => {
                let wide_id = wide(endpoint);
                unsafe { enumerator.GetDevice(pcwstr(&wide_id)) }.with_context(|| {
                    format!("The selected microphone {endpoint} is no longer connected")
                })?
            }
        };
        let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
            .context("Could not activate the selected microphone")?;
        let (format, raw_format) = read_mix_format(&client)?;
        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                0,
                BUFFER_DURATION,
                0,
                raw_format.as_ptr() as *const WAVEFORMATEX,
                None,
            )
        }
        .context("WASAPI refused the shared-mode microphone stream")?;
        let capture: IAudioCaptureClient =
            unsafe { client.GetService() }.context("WASAPI did not provide a capture client")?;
        unsafe { client.Start() }.context("Could not start the microphone meter")?;
        Ok(Self { id: id.to_string(), generation: 0, client, capture, format })
    }

    /// Reads at most one bounded batch of packets and updates the shared level.
    fn read(&mut self, shared: &Shared) -> Result<()> {
        let mut converted = [0i16; 2048];
        for _ in 0..MAX_PACKETS {
            let size = unsafe { self.capture.GetNextPacketSize() }
                .context("WASAPI stopped returning packet sizes")?;
            if size == 0 {
                break;
            }
            let mut data = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            unsafe { self.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None) }
                .context("WASAPI could not deliver a microphone packet")?;
            if frames > 0 {
                let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
                let usable = if silent { 0 } else { (frames as usize).min(MAX_FRAMES) };
                if usable > 0 && !data.is_null() {
                    let length = usable.saturating_mul(self.format.block_align as usize);
                    let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), length) };
                    self.format.convert_mono(bytes, usable, &mut converted, shared);
                } else {
                    update_level(shared, &[0i16; 64]);
                }
            }
            let _ = unsafe { self.capture.ReleaseBuffer(frames) };
        }
        Ok(())
    }
}

impl Drop for MeterDevice {
    fn drop(&mut self) {
        let _ = unsafe { self.client.Stop() };
    }
}

#[derive(Debug)]
enum SourceSpec {
    DefaultInput,
    Endpoint(String),
}

impl SourceSpec {
    fn parse(id: &str) -> Result<Self> {
        if matches!(id, "default_input" | "wasapi:default-input") {
            return Ok(Self::DefaultInput);
        }
        if let Some(endpoint) = id.strip_prefix("wasapi:input:") {
            return Ok(Self::Endpoint(endpoint.to_string()));
        }
        bail!("The selected audio source {id} is not a Windows microphone")
    }
}

struct PcmFormat {
    channels: u16,
    bits: u16,
    is_float: bool,
    block_align: u16,
}

impl PcmFormat {
    /// Downmixes one packet to mono i16 chunks and feeds the shared smoothing.
    fn convert_mono(&self, input: &[u8], frames: usize, converted: &mut [i16], shared: &Shared) {
        let channels = self.channels.max(1) as usize;
        let bytes_per_sample = (self.bits / 8).max(1) as usize;
        let frame_bytes = (self.block_align as usize).max(bytes_per_sample);
        let mut chunk = 0;
        for frame in 0..frames {
            let base = frame.saturating_mul(frame_bytes);
            let mut sum = 0.0f32;
            for channel in 0..channels {
                let offset = base.saturating_add(channel.saturating_mul(bytes_per_sample));
                sum += self.sample(input, offset);
            }
            let value = if channels == 0 { 0.0 } else { sum / channels as f32 };
            converted[chunk] = (value.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16;
            chunk += 1;
            if chunk == converted.len() {
                update_level(shared, &converted[..chunk]);
                chunk = 0;
            }
        }
        if chunk > 0 {
            update_level(shared, &converted[..chunk]);
        }
    }

    fn sample(&self, input: &[u8], offset: usize) -> f32 {
        match (self.is_float, self.bits) {
            (true, 32) => input
                .get(offset..offset + 4)
                .map(|bytes| f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
                .unwrap_or(0.0),
            (false, 16) => input
                .get(offset..offset + 2)
                .map(|bytes| i16::from_le_bytes([bytes[0], bytes[1]]) as f32 / 32768.0)
                .unwrap_or(0.0),
            (false, 32) => input
                .get(offset..offset + 4)
                .map(|bytes| {
                    i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f32
                        / 2_147_483_648.0
                })
                .unwrap_or(0.0),
            _ => 0.0,
        }
    }
}

fn update_level(shared: &Shared, samples: &[i16]) {
    let mut smoothing = shared.smoothing.lock().unwrap_or_else(PoisonError::into_inner);
    let level = smoothing.update(samples);
    drop(smoothing);
    shared.level.store(level, Ordering::SeqCst);
}

fn read_mix_format(client: &IAudioClient) -> Result<(PcmFormat, Vec<u8>)> {
    let pointer =
        unsafe { client.GetMixFormat() }.context("WASAPI did not provide a mix format")?;
    let base = unsafe { std::ptr::read_unaligned(pointer) };
    let bytes = std::mem::size_of::<WAVEFORMATEX>() + base.cbSize as usize;
    let owned = unsafe { std::slice::from_raw_parts(pointer as *const u8, bytes) }.to_vec();
    unsafe { CoTaskMemFree(Some(pointer as *const c_void)) };
    let format = parse_format(&owned)?;
    Ok((format, owned))
}

fn parse_format(owned: &[u8]) -> Result<PcmFormat> {
    let base = unsafe { std::ptr::read_unaligned(owned.as_ptr() as *const WAVEFORMATEX) };
    let format_tag = base.wFormatTag;
    let bits = base.wBitsPerSample;
    let mut is_float = format_tag == WAVE_FORMAT_IEEE_FLOAT;
    let mut is_pcm = format_tag == WAVE_FORMAT_PCM;
    if format_tag == WAVE_FORMAT_EXTENSIBLE
        && owned.len() >= std::mem::size_of::<WAVEFORMATEXTENSIBLE>()
    {
        let extensible =
            unsafe { std::ptr::read_unaligned(owned.as_ptr() as *const WAVEFORMATEXTENSIBLE) };
        let sub_format =
            unsafe { std::ptr::read_unaligned(std::ptr::addr_of!(extensible.SubFormat)) };
        is_float = sub_format == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
        is_pcm = sub_format == KSDATAFORMAT_SUBTYPE_PCM;
    }
    if !is_float && !is_pcm {
        bail!("The selected microphone uses an unsupported sample format");
    }
    if !matches!((is_float, bits), (true, 32) | (false, 16) | (false, 32)) {
        bail!("The selected microphone uses {bits}-bit samples; 16-bit PCM and 32-bit float are supported");
    }
    Ok(PcmFormat {
        channels: base.nChannels.max(1),
        bits,
        is_float,
        block_align: base.nBlockAlign.max(1),
    })
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn pcwstr(value: &[u16]) -> PCWSTR {
    PCWSTR(value.as_ptr())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_selected_default_or_named_microphone_is_accepted() {
        assert!(matches!(SourceSpec::parse("default_input"), Ok(SourceSpec::DefaultInput)));
        assert!(matches!(
            SourceSpec::parse("wasapi:default-input"),
            Ok(SourceSpec::DefaultInput)
        ));
        match SourceSpec::parse("wasapi:input:{0.0.1.00000000}.{mic}") {
            Ok(SourceSpec::Endpoint(id)) => {
                assert_eq!(id, "{0.0.1.00000000}.{mic}");
            }
            other => panic!("a named microphone must parse as an endpoint: {other:?}"),
        }
        assert!(SourceSpec::parse("default_output").is_err());
        assert!(SourceSpec::parse("wasapi:app:game.exe:123").is_err());
    }

    #[test]
    fn stereo_pcm16_is_downmixed_and_bounded() {
        let format = PcmFormat { channels: 2, bits: 16, is_float: false, block_align: 4 };
        // Two frames: full left/silent right, then silence.
        let mut raw = Vec::new();
        raw.extend_from_slice(&i16::MAX.to_le_bytes());
        raw.extend_from_slice(&0i16.to_le_bytes());
        raw.extend_from_slice(&0i16.to_le_bytes());
        raw.extend_from_slice(&0i16.to_le_bytes());
        let mut converted = [0i16; 8];
        let shared = Shared {
            gate: Mutex::new(()),
            requested: Mutex::new(Requested {
                id: String::new(),
                generation: 0,
                last_poll: None,
            }),
            level: AtomicU8::new(0),
            reason: Mutex::new(None),
            smoothing: Mutex::new(SmoothLevel::default()),
            paused: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            device_alive: AtomicBool::new(false),
            worker_exited: AtomicBool::new(false),
        };
        format.convert_mono(&raw, 2, &mut converted, &shared);
        assert_eq!(converted[0], 16_383);
        assert_eq!(converted[1], 0);
        assert!(shared.level.load(Ordering::SeqCst) > 0);
    }

    #[test]
    fn the_pcm_format_parser_accepts_pcm16_and_rejects_unsupported_widths() {
        let base = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM,
            nChannels: 1,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 96_000,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let bytes = unsafe {
            std::slice::from_raw_parts(
                &base as *const WAVEFORMATEX as *const u8,
                std::mem::size_of::<WAVEFORMATEX>(),
            )
        };
        let format = parse_format(bytes).unwrap();
        assert_eq!(format.channels, 1);
        assert_eq!(format.bits, 16);
        assert!(!format.is_float);

        let odd = WAVEFORMATEX { wBitsPerSample: 24, nBlockAlign: 3, ..base };
        let bytes = unsafe {
            std::slice::from_raw_parts(
                &odd as *const WAVEFORMATEX as *const u8,
                std::mem::size_of::<WAVEFORMATEX>(),
            )
        };
        assert!(parse_format(bytes).is_err());
    }
}
