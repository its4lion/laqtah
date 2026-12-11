//! WASAPI capture: render-endpoint loopback, microphone endpoints and the documented
//! (build-dependent) process-loopback path.
//!
//! Every source owns one thread. The thread creates its named-pipe server before FFmpeg starts,
//! then opens the WASAPI client and reports readiness. It connects the pipe only after the
//! worker has spawned FFmpeg, so a failed endpoint never leaves an encoder reading a dead pipe.

use super::Shared;
use super::picker::{pcwstr, wide};
use anyhow::{Context, Result, bail};
use std::ffi::c_void;
use std::io::Write;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    ActivateAudioInterfaceAsync, DEVICE_STATE_ACTIVE, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    WAVEFORMATEX, WAVEFORMATEXTENSIBLE, eCapture, eConsole, eRender,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::PIPE_ACCESS_OUTBOUND;
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
};
use windows::Win32::System::Com::{
    BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    STGM_READ,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    CreateEventW, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW, WaitForSingleObject,
};
use windows::Win32::System::Variant::VT_BLOB;
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::core::{ComObject, GUID, Interface, Ref, w};

const PKEY_DEVICE_FRIENDLY_NAME: windows::Win32::Foundation::PROPERTYKEY =
    windows::Win32::Foundation::PROPERTYKEY {
        fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
        pid: 14,
    };
/// Minimal COM callback that turns the asynchronous process-loopback activation into an event.
/// It deliberately stores only a handle value; WASAPI may call it from an MTA worker thread.
#[windows::core::implement(IActivateAudioInterfaceCompletionHandler)]
struct ActivationHandler {
    event: isize,
}

impl IActivateAudioInterfaceCompletionHandler_Impl for ActivationHandler_Impl {
    fn ActivateCompleted(
        &self,
        _operation: Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        unsafe { windows::Win32::System::Threading::SetEvent(HANDLE(self.event as *mut c_void)) }
    }
}

const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xfffe;
const KSDATAFORMAT_SUBTYPE_PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
    GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

/// One discoverable WASAPI endpoint. This mirrors the `AudioSource` shape a future Windows
/// `laqtah-capabilities` backend needs; the engine itself resolves only the ids it is given.
#[derive(Clone, Debug)]
pub(super) struct EndpointInfo {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) input: bool,
}

/// Enumerates active render and capture endpoints.
pub(super) fn endpoints() -> Result<Vec<EndpointInfo>> {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok();
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .context("WASAPI device enumeration is unavailable")?;
    let mut found = Vec::new();
    for input in [false, true] {
        let flow = if input { eCapture } else { eRender };
        let collection = unsafe { enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) }
            .context("Could not enumerate WASAPI endpoints")?;
        let count = unsafe { collection.GetCount() }.context("Could not count WASAPI endpoints")?;
        for index in 0..count {
            let device = unsafe { collection.Item(index) }
                .with_context(|| format!("Could not open WASAPI endpoint {index}"))?;
            let id = endpoint_id(&device)?;
            let label = endpoint_label(&device).unwrap_or_else(|_| id.clone());
            found.push(EndpointInfo { id, label, input });
        }
    }
    Ok(found)
}

/// The PCM input FFmpeg will read from a named pipe.
#[derive(Clone, Debug)]
pub(super) struct AudioInput {
    pub(super) pipe_path: String,
    pub(super) sample_rate: u32,
}

/// Startup metadata sent back to the worker.
#[derive(Clone, Debug)]
pub(super) struct AudioInfo {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) sample_rate: u32,
}

/// A spawned audio source. The worker waits for `ready`, spawns FFmpeg, sends `go`, then waits
/// for `started` before committing to the session.
pub(super) struct SourceHandle {
    pub(super) ready: Receiver<Result<AudioInfo, String>>,
    pub(super) go: SyncSender<()>,
    pub(super) started: Receiver<Result<(), String>>,
    pub(super) join: std::thread::JoinHandle<()>,
}

/// Spawns one WASAPI source thread.
pub(super) fn spawn(
    source_id: String,
    pipe_path: String,
    shared: Arc<Shared>,
) -> Result<SourceHandle> {
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let (go_tx, go_rx) = mpsc::sync_channel(1);
    let (started_tx, started_rx) = mpsc::sync_channel(1);
    let panic_shared = shared.clone();
    let panic_id = source_id.clone();
    let thread = std::thread::Builder::new()
        .name(format!("laqtah-wasapi-{source_id}"))
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_source(&source_id, &pipe_path, shared, ready_tx, go_rx, started_tx)
            }));
            match result {
                Ok(Err(error)) => {
                    // The sender may already have delivered a ready error; the second send is
                    // ignored by the disconnected worker and never hides the first failure.
                    eprintln!("Laqtah audio source {source_id} stopped: {error:#}");
                }
                Err(_) => panic_shared.fail(panic_id),
                Ok(Ok(())) => {}
            }
        })
        .context("Could not start a WASAPI capture thread")?;
    Ok(SourceHandle { ready: ready_rx, go: go_tx, started: started_rx, join: thread })
}

fn run_source(
    source_id: &str,
    pipe_path: &str,
    shared: Arc<Shared>,
    ready: mpsc::SyncSender<Result<AudioInfo, String>>,
    go: Receiver<()>,
    started: mpsc::SyncSender<Result<(), String>>,
) -> Result<()> {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok();
    let initial_gain = f32::from(shared.gain(source_id)) / 100.0;
    let prepared = prepare_source(source_id, pipe_path, initial_gain)
        .map_err(|error| error.to_string())
        .and_then(|prepared| {
            let info = AudioInfo {
                id: prepared.info.id.clone(),
                label: prepared.info.label.clone(),
                sample_rate: prepared.info.sample_rate,
            };
            ready
                .send(Ok(info))
                .map_err(|_| "The capture worker stopped before audio started".to_string())?;
            Ok(prepared)
        });
    let mut prepared = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            let _ = ready.send(Err(error));
            return Ok(());
        }
    };

    if go.recv_timeout(Duration::from_secs(30)).is_err() || shared.stop_requested() {
        return Ok(());
    }
    if shared.stop_requested() {
        return Ok(());
    }
    let Some(pipe) = prepared.pipe.take() else {
        let _ = started.send(Err("The audio pipe was already closed".to_string()));
        return Ok(());
    };
    let writer = match connect_pipe_server(&pipe) {
        Ok(()) => pipe,
        Err(error) => {
            let _ = started.send(Err(error.to_string()));
            return Ok(());
        }
    };
    if let Err(error) = unsafe { prepared.client.Start() } {
        let _ = started.send(Err(format!("Could not start WASAPI capture: {error}")));
        return Ok(());
    }
    if started.send(Ok(())).is_err() {
        let _ = unsafe { prepared.client.Stop() };
        return Ok(());
    }

    let result = read_loop(&mut prepared, writer, &shared);
    let _ = unsafe { prepared.client.Stop() };
    if let Err(error) = result
        && !shared.stop_requested()
    {
        shared.fail(prepared.info.label.clone());
        eprintln!("Laqtah audio source {} failed: {error:#}", prepared.info.label);
    }
    Ok(())
}

struct PreparedSource {
    info: AudioInfo,
    pipe: Option<std::fs::File>,
    client: IAudioClient,
    capture: IAudioCaptureClient,
    format: PcmFormat,
    gain: f32,
    loopback: bool,
}

struct PcmFormat {
    channels: u16,
    sample_rate: u32,
    bits: u16,
    is_float: bool,
    block_align: u16,
}

fn prepare_source(source_id: &str, pipe_path: &str, gain: f32) -> Result<PreparedSource> {
    let spec = SourceSpec::parse(source_id)?;
    let input = spec.is_input();
    let process_loopback = matches!(&spec, SourceSpec::Process { .. });
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .context("WASAPI device enumeration is unavailable")?;
    let (client, label) = match spec {
        SourceSpec::DefaultOutput => {
            let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
                .context("No default playback device is available")?;
            (
                unsafe { device.Activate(CLSCTX_ALL, None) }
                    .context("Could not activate the default playback device")?,
                endpoint_label(&device).unwrap_or_else(|_| "Default output".to_string()),
            )
        }
        SourceSpec::DefaultInput => {
            let device = unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) }
                .context("No default microphone is available")?;
            (
                unsafe { device.Activate(CLSCTX_ALL, None) }
                    .context("Could not activate the default microphone")?,
                endpoint_label(&device).unwrap_or_else(|_| "Default microphone".to_string()),
            )
        }
        SourceSpec::Endpoint { id, .. } => {
            let wide_id = wide(&id);
            let device = unsafe { enumerator.GetDevice(pcwstr(&wide_id)) }.with_context(|| {
                format!("The selected audio device {id} is no longer connected")
            })?;
            (
                unsafe { device.Activate(CLSCTX_ALL, None) }
                    .context("Could not activate the selected audio device")?,
                endpoint_label(&device).unwrap_or_else(|_| id.clone()),
            )
        }
        SourceSpec::Process { pid, exe } => {
            // Process ids are reusable. Revalidate the executable captured at discovery time
            // instead of recording whatever now owns the same pid.
            verify_process(pid, &exe)?;
            let label = format!("Application audio: {exe} ({pid})");
            (process_loopback_client(pid)?, label)
        }
        SourceSpec::Unknown => {
            bail!("The selected audio source {source_id} is not a Windows source")
        }
    };
    let (format, raw_format) =
        if process_loopback { fixed_process_loopback_format() } else { read_mix_format(&client)? };
    let flags = if input { 0 } else { AUDCLNT_STREAMFLAGS_LOOPBACK };
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            flags,
            2_000_000,
            0,
            raw_format.as_ptr() as *const WAVEFORMATEX,
            None,
        )
    }
    .with_context(|| {
        format!(
            "WASAPI refused a shared-mode {} stream at {} Hz",
            if input { "microphone" } else { "loopback" },
            format.sample_rate
        )
    })?;
    let capture: IAudioCaptureClient =
        unsafe { client.GetService() }.context("WASAPI did not provide a capture client")?;
    let pipe = create_pipe_server(pipe_path)?;
    Ok(PreparedSource {
        info: AudioInfo { id: source_id.to_string(), label, sample_rate: format.sample_rate },
        pipe: Some(pipe),
        client,
        capture,
        format,
        gain,
        loopback: !input,
    })
}

enum SourceSpec {
    DefaultOutput,
    DefaultInput,
    Endpoint { id: String, input: bool },
    Process { pid: u32, exe: String },
    Unknown,
}

impl SourceSpec {
    fn is_input(&self) -> bool {
        matches!(self, Self::DefaultInput | Self::Endpoint { input: true, .. })
    }

    fn parse(id: &str) -> Result<Self> {
        if matches!(id, "default_output" | "wasapi:default-output") {
            return Ok(Self::DefaultOutput);
        }
        if matches!(id, "default_input" | "wasapi:default-input") {
            return Ok(Self::DefaultInput);
        }
        if let Some(id) = id.strip_prefix("wasapi:output:") {
            return Ok(Self::Endpoint { id: id.to_string(), input: false });
        }
        if let Some(id) = id.strip_prefix("wasapi:input:") {
            return Ok(Self::Endpoint { id: id.to_string(), input: true });
        }
        if let Some(rest) = id.strip_prefix("wasapi:app:") {
            let (exe, pid) =
                rest.rsplit_once(':').context("application source has no process id")?;
            return Ok(Self::Process {
                exe: exe.to_string(),
                pid: pid.parse().context("application source has an invalid process id")?,
            });
        }
        Ok(Self::Unknown)
    }
}

fn endpoint_id(device: &IMMDevice) -> Result<String> {
    let pointer = unsafe { device.GetId() }.context("Could not read the audio endpoint id")?;
    let value =
        unsafe { pointer.to_string() }.context("The audio endpoint id is not valid UTF-16")?;
    unsafe { CoTaskMemFree(Some(pointer.0 as *const c_void)) };
    Ok(value)
}

fn endpoint_label(device: &IMMDevice) -> Result<String> {
    let store: IPropertyStore = unsafe { device.OpenPropertyStore(STGM_READ) }
        .context("Could not open the audio endpoint properties")?;
    let value = unsafe { store.GetValue(&PKEY_DEVICE_FRIENDLY_NAME) }
        .context("Could not read the audio endpoint name")?;
    let mut buffer = [0u16; 512];
    unsafe {
        windows::Win32::System::Com::StructuredStorage::PropVariantToString(&value, &mut buffer)
    }
    .context("Could not convert the audio endpoint name")?;
    let length = buffer.iter().position(|unit| *unit == 0).unwrap_or(buffer.len());
    Ok(String::from_utf16_lossy(&buffer[..length]))
}

fn read_mix_format(client: &IAudioClient) -> Result<(PcmFormat, Vec<u8>)> {
    let pointer =
        unsafe { client.GetMixFormat() }.context("WASAPI did not provide a mix format")?;
    let base = unsafe { std::ptr::read_unaligned(pointer) };
    let bytes = std::mem::size_of::<WAVEFORMATEX>() + base.cbSize as usize;
    let owned = unsafe { std::slice::from_raw_parts(pointer as *const u8, bytes) }.to_vec();
    unsafe { CoTaskMemFree(Some(pointer as *const c_void)) };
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
        bail!("The selected audio device uses an unsupported sample format");
    }
    if !matches!(bits, 16 | 32) {
        bail!(
            "The selected audio device uses {bits}-bit samples; 16-bit PCM and 32-bit float are supported"
        );
    }
    if bits == 32 && !is_float {
        bail!("The selected audio device uses 32-bit PCM; only 32-bit float is supported");
    }
    Ok((
        PcmFormat {
            channels: base.nChannels.max(1),
            sample_rate: base.nSamplesPerSec,
            bits,
            is_float,
            block_align: base.nBlockAlign.max(1),
        },
        owned,
    ))
}

/// Confirms that the selected process id still belongs to the executable discovered earlier.
/// A reused pid must fail the source instead of capturing a different application's audio.
fn verify_process(pid: u32, expected: &str) -> Result<()> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
        .with_context(|| {
            format!("The selected application {expected} is no longer running (process {pid})")
        })?;
    let mut buffer = vec![0u16; 32_768];
    let mut length = buffer.len() as u32;
    let query = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buffer.as_mut_ptr()),
            &mut length,
        )
    };
    let _ = unsafe { CloseHandle(process) };
    query.with_context(|| {
        format!("Could not read the executable of the selected application {expected} ({pid})")
    })?;
    let path = String::from_utf16_lossy(&buffer[..length as usize]);
    let actual = Path::new(&path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.clone());
    if !actual.eq_ignore_ascii_case(expected) {
        bail!(
            "Process {pid} is now {actual}, not the selected application {expected}. Choose the \
             application again; Laqtah will not record a different process in its place."
        );
    }
    Ok(())
}

fn process_loopback_client(pid: u32) -> Result<IAudioClient> {
    let event = unsafe { CreateEventW(None, false, false, windows::core::PCWSTR::null()) }
        .context("Could not create the process-loopback activation event")?;
    let handler = ComObject::new(ActivationHandler { event: event.0 as isize })
        .to_interface::<IActivateAudioInterfaceCompletionHandler>();

    let params = Box::new(AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    });
    let mut activation = PROPVARIANT::default();
    activation.Anonymous = PROPVARIANT_0 {
        Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
            vt: VT_BLOB,
            wReserved1: 0,
            wReserved2: 0,
            wReserved3: 0,
            Anonymous: PROPVARIANT_0_0_0 {
                blob: BLOB {
                    cbSize: std::mem::size_of_val(params.as_ref()) as u32,
                    pBlobData: params.as_ref() as *const _ as *mut u8,
                },
            },
        }),
    };

    let operation = match unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&activation),
            &handler,
        )
    } {
        Ok(operation) => operation,
        Err(error) => {
            let _ = unsafe { CloseHandle(event) };
            return Err(error).context(
                "Process-loopback activation is unavailable; it needs a supported Windows 10/11 build",
            );
        }
    };
    let wait = unsafe { WaitForSingleObject(event, 10_000) };
    if wait == WAIT_TIMEOUT {
        // The completion handler may still run. Keeping the event alive is safer than closing a
        // handle another thread may signal; this path is a rare, reported activation failure.
        bail!("Process-loopback activation timed out for process {pid}");
    }
    if wait != WAIT_OBJECT_0 {
        bail!("Process-loopback activation failed for process {pid}");
    }
    let _ = unsafe { CloseHandle(event) };

    let mut result = windows::core::HRESULT(0);
    let mut interface = None;
    unsafe { operation.GetActivateResult(&mut result, &mut interface) }
        .context("Process-loopback activation returned no result")?;
    result.ok().context("Windows refused process-loopback capture for this application")?;
    interface
        .context("Process-loopback activation returned no audio client")?
        .cast::<IAudioClient>()
        .context("Process-loopback activation did not return IAudioClient")
}

fn fixed_process_loopback_format() -> (PcmFormat, Vec<u8>) {
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM,
        nChannels: 2,
        nSamplesPerSec: 48_000,
        nAvgBytesPerSec: 48_000 * 4,
        nBlockAlign: 4,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    let bytes = unsafe {
        std::slice::from_raw_parts(
            &format as *const WAVEFORMATEX as *const u8,
            std::mem::size_of::<WAVEFORMATEX>(),
        )
    }
    .to_vec();
    (
        PcmFormat { channels: 2, sample_rate: 48_000, bits: 16, is_float: false, block_align: 4 },
        bytes,
    )
}

/// A DACL that grants the pipe to its owner only.
///
/// Windows' default named-pipe descriptor can admit other local users. These pipes carry
/// capture audio, controller commands and window activation, so access is narrowed to the user
/// that created the process.
struct PipeSecurity {
    descriptor: PSECURITY_DESCRIPTOR,
    attributes: SECURITY_ATTRIBUTES,
}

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

impl Drop for PipeSecurity {
    fn drop(&mut self) {
        if !self.descriptor.is_invalid() {
            let _ = unsafe { LocalFree(Some(HLOCAL(self.descriptor.0))) };
        }
    }
}

fn create_pipe_server(path: &str) -> Result<std::fs::File> {
    let name = wide(path);
    let security = PipeSecurity::new()?;
    let handle = unsafe {
        CreateNamedPipeW(
            pcwstr(&name),
            PIPE_ACCESS_OUTBOUND,
            PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            1 << 20,
            1 << 20,
            0,
            Some(&security.attributes),
        )
    };
    if handle.is_invalid() {
        bail!("Could not create the audio pipe {path}: {}", windows::core::Error::from_thread());
    }
    Ok(unsafe { std::fs::File::from_raw_handle(handle.0) })
}

fn connect_pipe_server(pipe: &std::fs::File) -> Result<()> {
    let raw = HANDLE(pipe.as_raw_handle());
    if let Err(error) = unsafe { ConnectNamedPipe(raw, None) } {
        let code = error.code().0 as u32;
        if code & 0xffff != ERROR_PIPE_CONNECTED.0 {
            bail!("FFmpeg did not connect the audio pipe: {error}");
        }
    }
    Ok(())
}

// TODO(windows): push-to-talk has no controller-to-engine channel yet. When one exists, gate
// the microphone samples here (with a short fade) rather than muting the system endpoint.
fn read_loop(
    source: &mut PreparedSource,
    mut writer: std::fs::File,
    shared: &Shared,
) -> Result<()> {
    let mut last_qpc = None;
    let mut last_write = std::time::Instant::now();
    loop {
        if shared.stop_requested() {
            return Ok(());
        }
        let mut wrote = false;
        loop {
            let size = unsafe { source.capture.GetNextPacketSize() }
                .context("WASAPI stopped returning packet sizes")?;
            if size == 0 {
                break;
            }
            let mut data = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            let mut qpc = 0u64;
            unsafe {
                source.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut qpc))
            }
            .context("WASAPI could not deliver a capture packet")?;
            let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
            let bytes = if silent {
                Vec::new()
            } else {
                let length = frames as usize * source.format.block_align as usize;
                unsafe { std::slice::from_raw_parts(data, length) }.to_vec()
            };
            let _ = unsafe { source.capture.ReleaseBuffer(frames) };
            if frames == 0 {
                continue;
            }
            let qpc = (qpc > 0).then_some(qpc);
            if let (Some(previous), Some(current)) = (last_qpc, qpc) {
                let elapsed = current.saturating_sub(previous);
                let expected =
                    (elapsed as f64 * source.format.sample_rate as f64 / 10_000_000.0) as u32;
                if expected > frames {
                    write_silence(
                        &mut writer,
                        (expected - frames).min(source.format.sample_rate * 2),
                    )?;
                }
            }
            let target_gain = f32::from(shared.gain(&source.info.id)) / 100.0;
            let pcm = if silent {
                silence(frames)
            } else {
                convert(&bytes, &source.format, frames, source.gain, target_gain)
            };
            // Ramp from the previous level so a slider move never clicks.
            source.gain = target_gain;
            writer.write_all(&pcm).context("The audio pipe closed")?;
            last_qpc = qpc.or(last_qpc);
            last_write = std::time::Instant::now();
            wrote = true;
        }
        if !wrote && source.loopback && last_write.elapsed() > Duration::from_millis(100) {
            // Keep a loopback track alive through silence. Advance the synthetic QPC so the next
            // real packet does not fill the same interval a second time.
            let frames = (source.format.sample_rate / 10).max(1);
            write_silence(&mut writer, frames)?;
            advance_qpc(&mut last_qpc, frames, source.format.sample_rate);
            last_write = std::time::Instant::now();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn silence(frames: u32) -> Vec<u8> {
    vec![0u8; frames as usize * 4]
}

fn advance_qpc(qpc: &mut Option<u64>, frames: u32, sample_rate: u32) {
    if let Some(value) = qpc {
        *value =
            value.saturating_add(u64::from(frames) * 10_000_000 / u64::from(sample_rate.max(1)));
    }
}

fn write_silence(writer: &mut std::fs::File, frames: u32) -> Result<()> {
    writer.write_all(&silence(frames)).context("The audio pipe closed")
}

fn convert(input: &[u8], format: &PcmFormat, frames: u32, gain_from: f32, gain_to: f32) -> Vec<u8> {
    let mut output = Vec::with_capacity(frames as usize * 4);
    let channels = format.channels.max(1) as usize;
    let bytes_per_sample = (format.bits / 8) as usize;
    let frame_bytes = bytes_per_sample * channels;
    for frame in 0..frames as usize {
        let progress = if frames > 1 { frame as f32 / (frames - 1) as f32 } else { 1.0 };
        let gain = gain_from + (gain_to - gain_from) * progress;
        let base = frame * frame_bytes.max(format.block_align as usize);
        let mut left = 0.0f32;
        let mut right = 0.0f32;
        for channel in 0..2 {
            let sample_channel = channel.min(channels - 1);
            let offset = base + sample_channel * bytes_per_sample;
            let value = if format.is_float && bytes_per_sample >= 4 {
                input
                    .get(offset..offset + 4)
                    .map(|bytes| f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
                    .unwrap_or(0.0)
            } else if bytes_per_sample >= 2 {
                input
                    .get(offset..offset + 2)
                    .map(|bytes| i16::from_le_bytes([bytes[0], bytes[1]]) as f32 / 32768.0)
                    .unwrap_or(0.0)
            } else {
                0.0
            };
            if channel == 0 {
                left = value;
            } else {
                right = value;
            }
        }
        output.extend_from_slice(&to_i16(left * gain).to_le_bytes());
        output.extend_from_slice(&to_i16(right * gain).to_le_bytes());
    }
    output
}

fn to_i16(value: f32) -> i16 {
    (value.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contract_audio_ids_parse_without_touching_a_device() {
        assert!(matches!(SourceSpec::parse("default_output"), Ok(SourceSpec::DefaultOutput)));
        assert!(matches!(SourceSpec::parse("wasapi:default-input"), Ok(SourceSpec::DefaultInput)));
        match SourceSpec::parse("wasapi:output:{0.0.0.00000000}.{speaker}") {
            Ok(SourceSpec::Endpoint { id, input }) => {
                assert!(!input);
                assert_eq!(id, "{0.0.0.00000000}.{speaker}");
            }
            _ => panic!("an output endpoint must parse as a non-input endpoint"),
        }
        match SourceSpec::parse("wasapi:input:{0.0.1.00000000}.{mic}") {
            Ok(SourceSpec::Endpoint { id, input }) => {
                assert!(input);
                assert_eq!(id, "{0.0.1.00000000}.{mic}");
            }
            _ => panic!("an input endpoint must parse as an input endpoint"),
        }
        match SourceSpec::parse("wasapi:app:game.exe:4242") {
            Ok(SourceSpec::Process { pid, exe }) => {
                assert_eq!(pid, 4242);
                assert_eq!(exe, "game.exe");
            }
            _ => panic!("an application source must carry its executable and pid"),
        }
        assert!(matches!(SourceSpec::parse("default-speaker"), Ok(SourceSpec::Unknown)));
    }
}
