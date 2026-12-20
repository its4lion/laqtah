//! Windows capability discovery: WGC targets and WASAPI endpoints.
//!
//! This module returns the same contract shapes as the Linux backend. Target ids are stable
//! hex-encoded identities resolved by the Windows engine picker; no target is silently replaced.

use super::{QUALITIES, REPLAY_OPTIONS, VIDEO_BITRATE_PRESETS_KBPS};
use anyhow::{Context, Result};
use laqtah_contract::{
    AudioSource, AudioSourceKind, CONTRACT_VERSION, Capabilities, CaptureTarget, CaptureTargetKind,
    VideoCodec,
};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::Path;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, PROPERTYKEY, S_OK};
use windows::Win32::Graphics::Gdi::{
    DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW,
    HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};
use windows::Win32::Media::Audio::{
    AudioSessionStateActive, DEVICE_STATE_ACTIVE, IAudioSessionControl2, IAudioSessionManager2,
    IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eRender,
};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PropVariantToString};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, STGM_READ,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GA_ROOT, GWL_EXSTYLE, GetAncestor, GetClassNameW, GetWindowLongPtrW,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
    WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, GUID, Interface, PCWSTR, PWSTR};

const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY =
    PROPERTYKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 14 };

/// Reads the engine version string. WGC and WASAPI are part of Windows; FFmpeg is bundled by
/// the installer and is not queried by this read-only discovery path.
pub fn engine_version() -> Result<String> {
    Ok("Windows.Graphics.Capture + WASAPI + bundled FFmpeg".to_string())
}

/// Lists monitors and visible, titled top-level windows.
pub fn capture_targets() -> Result<Vec<CaptureTarget>> {
    let mut targets = monitors()?;
    targets.extend(windows()?);
    Ok(targets)
}

/// Lists WASAPI render/capture endpoints and the default pseudo-endpoints.
pub fn audio_sources() -> Result<Vec<AudioSource>> {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok();
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .context("WASAPI device enumeration is unavailable")?;
    let mut sources = vec![
        AudioSource {
            id: "default_output".into(),
            label: "Default output".into(),
            kind: AudioSourceKind::DefaultOutput,
        },
        AudioSource {
            id: "default_input".into(),
            label: "Default microphone".into(),
            kind: AudioSourceKind::DefaultInput,
        },
    ];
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
            sources.push(AudioSource {
                id: format!("wasapi:{}:{id}", if input { "input" } else { "output" }),
                label,
                kind: if input { AudioSourceKind::Input } else { AudioSourceKind::Output },
            });
        }
    }
    sources.extend(application_sources(&enumerator));
    Ok(sources)
}

/// Lists applications that currently own an active render session.
///
/// A process is listed once even when it has several sessions or plays to several endpoints.
/// The id carries the process id because capture is process-tree loopback, not a per-stream
/// selector. Sessions that are inactive, belong to Laqtah, or are the system-sounds session are
/// skipped. Failure to open a session manager is not fatal: device sources remain available.
fn application_sources(enumerator: &IMMDeviceEnumerator) -> Vec<AudioSource> {
    let own_pid = std::process::id();
    let Ok(collection) = (unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) })
    else {
        return Vec::new();
    };
    let count = unsafe { collection.GetCount() }.unwrap_or(0);
    let mut found: Vec<(u32, String, String)> = Vec::new();
    for index in 0..count {
        let Ok(device) = (unsafe { collection.Item(index) }) else { continue };
        let Ok(manager) = (unsafe { device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) })
        else {
            continue;
        };
        let Ok(sessions) = (unsafe { manager.GetSessionEnumerator() }) else { continue };
        let Ok(session_count) = (unsafe { sessions.GetCount() }) else { continue };
        for session_index in 0..session_count {
            let Ok(control) = (unsafe { sessions.GetSession(session_index) }) else { continue };
            let Ok(control) = control.cast::<IAudioSessionControl2>() else { continue };
            // System sounds have no process to capture and are skipped, as is our own audio.
            // `IsSystemSoundsSession` returns S_OK for system sounds and S_FALSE otherwise; both
            // are non-negative HRESULTs, so this must compare with S_OK rather than `is_ok`.
            if unsafe { control.IsSystemSoundsSession() } == S_OK {
                continue;
            }
            let active =
                unsafe { control.GetState() }.map(|state| state == AudioSessionStateActive);
            if !matches!(active, Ok(true)) {
                continue;
            }
            let Ok(pid) = (unsafe { control.GetProcessId() }) else { continue };
            if pid == 0 || pid == own_pid {
                continue;
            }
            if found.iter().any(|(known, _, _)| *known == pid) {
                continue;
            }
            let Some(exe) = (unsafe { process_name(pid) }) else { continue };
            let stem = exe
                .strip_suffix(".exe")
                .or_else(|| exe.strip_suffix(".EXE"))
                .unwrap_or(&exe)
                .to_string();
            found.push((pid, exe, stem));
        }
    }
    found.sort_by(|left, right| {
        left.2.to_lowercase().cmp(&right.2.to_lowercase()).then(left.0.cmp(&right.0))
    });
    // Browsers and chat clients commonly run several audio-producing processes with the same
    // executable name. Keep one row per process but show the pid when the name is ambiguous.
    let mut names: HashMap<String, usize> = HashMap::new();
    for (_, _, label) in &found {
        *names.entry(label.to_lowercase()).or_default() += 1;
    }
    found
        .into_iter()
        .map(|(pid, exe, label)| {
            let ambiguous = names.get(&label.to_lowercase()).copied().unwrap_or(0) > 1;
            AudioSource {
                id: format!("wasapi:app:{exe}:{pid}"),
                label: if ambiguous { format!("{label} ({pid})") } else { label },
                kind: AudioSourceKind::Application,
            }
        })
        .collect()
}

/// Whether the Windows engine can keep its replay ring on disk.
///
/// The WGC adapter has a file-backed fragmented-MP4 ring, currently for H.264, HEVC and AV1.
/// VP8/VP9 use Matroska and are refused by the engine when Disk is selected; that codec-level
/// limitation is reported at start, not by this engine-wide flag.
pub fn disk_replay_supported() -> bool {
    true
}

/// Builds the capability report.
pub fn capabilities() -> Result<Capabilities> {
    Ok(Capabilities {
        contract_version: CONTRACT_VERSION,
        engine: "wgc+wasapi+ffmpeg".to_string(),
        engine_version: engine_version()?,
        capture_targets: capture_targets()?,
        audio_sources: audio_sources()?,
        max_audio_tracks: None,
        // Windows source/track counts are not measured yet; do not advertise a tested count.
        tested_audio_tracks: 0,
        // App audio is listed from active sessions. Whether process loopback can actually be
        // opened depends on the Windows build and is reported by the engine at start, not here.
        audio_source_warning: None,
        qualities: QUALITIES.to_vec(),
        // FFmpeg can encode all five in software; the engine probes the selected encoder at
        // start and reports a precise error when the chosen family is unavailable.
        video_codecs: VideoCodec::ALL.to_vec(),
        video_bitrate_options: VIDEO_BITRATE_PRESETS_KBPS.to_vec(),
        replay_seconds_options: REPLAY_OPTIONS.to_vec(),
        supports_replay: true,
        // The WGC worker writes one continuous Matroska session file and finalizes it on stop.
        // This is implemented in source only; the real-Windows validation gate still applies.
        supports_session_recording: true,
        // The controller fills RAM/disk figures for the library root.
        memory: None,
    })
}

fn monitors() -> Result<Vec<CaptureTarget>> {
    let mut found = Vec::new();
    let data = LPARAM(&mut found as *mut Vec<CaptureTarget> as isize);
    unsafe {
        EnumDisplayMonitors(None, None, Some(enum_monitor), data).ok().context(
            "Could not enumerate displays; this Windows session may have no interactive desktop",
        )?;
    }
    Ok(found)
}

unsafe extern "system" fn enum_monitor(
    monitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut windows::Win32::Foundation::RECT,
    data: LPARAM,
) -> BOOL {
    let found = unsafe { &mut *(data.0 as *mut Vec<CaptureTarget>) };
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    let result =
        unsafe { GetMonitorInfoW(monitor, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO) };
    if !result.as_bool() {
        return BOOL(1);
    }
    let device = String::from_utf16_lossy(
        &info.szDevice[..info.szDevice.iter().position(|unit| *unit == 0).unwrap_or(0)],
    );
    if device.is_empty() {
        return BOOL(1);
    }
    let short = device.trim_start_matches(r"\\.\");
    let mut width =
        (info.monitorInfo.rcMonitor.right - info.monitorInfo.rcMonitor.left).max(0) as u32;
    let mut height =
        (info.monitorInfo.rcMonitor.bottom - info.monitorInfo.rcMonitor.top).max(0) as u32;
    let mut mode =
        DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
    let device_wide: Vec<u16> = device.encode_utf16().chain(std::iter::once(0)).collect();
    if unsafe {
        EnumDisplaySettingsW(
            PCWSTR::from_raw(device_wide.as_ptr()),
            ENUM_CURRENT_SETTINGS,
            &mut mode,
        )
    }
    .as_bool()
    {
        width = mode.dmPelsWidth.max(width);
        height = mode.dmPelsHeight.max(height);
    }
    found.push(CaptureTarget {
        id: format!("monitor:{}", encode_component(&device)),
        label: format!("{short} ({width}x{height})"),
        kind: CaptureTargetKind::Monitor,
        native_width: (width > 0).then_some(width),
        native_height: (height > 0).then_some(height),
    });
    BOOL(1)
}

fn windows() -> Result<Vec<CaptureTarget>> {
    let mut found: Vec<CaptureTarget> = Vec::new();
    let data = LPARAM(&mut found as *mut Vec<CaptureTarget> as isize);
    unsafe {
        EnumWindows(Some(enum_window), data).context("Could not enumerate desktop windows")?;
    }
    found.sort_by(|left, right| left.label.cmp(&right.label));
    Ok(found)
}

unsafe extern "system" fn enum_window(hwnd: HWND, data: LPARAM) -> BOOL {
    let found = unsafe { &mut *(data.0 as *mut Vec<CaptureTarget>) };
    if let Some(target) = unsafe { inspect_window(hwnd) } {
        found.push(target);
    }
    BOOL(1)
}

unsafe fn inspect_window(hwnd: HWND) -> Option<CaptureTarget> {
    if !unsafe { IsWindowVisible(hwnd).as_bool() } || unsafe { GetAncestor(hwnd, GA_ROOT) } != hwnd
    {
        return None;
    }
    let ex_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    if ex_style & WS_EX_TOOLWINDOW.0 != 0 {
        return None;
    }
    let title = unsafe { window_text(hwnd) }?;
    if title.trim().is_empty() {
        return None;
    }
    let class = unsafe { window_class(hwnd) }?;
    if matches!(class.as_str(), "Progman" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "WorkerW")
    {
        return None;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == std::process::id() {
        return None;
    }
    let process = unsafe { process_name(pid) }?;
    if process.eq_ignore_ascii_case("laqtah.exe") {
        return None;
    }
    let mut rect = windows::Win32::Foundation::RECT::default();
    let size = if unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok() {
        (Some((rect.right - rect.left).max(0) as u32), Some((rect.bottom - rect.top).max(0) as u32))
    } else {
        (None, None)
    };
    Some(CaptureTarget {
        id: format!(
            "window:{}:{}:{}",
            encode_component(&process),
            encode_component(&class),
            encode_component(&title)
        ),
        label: format!("{title} — {process}"),
        kind: CaptureTargetKind::Window,
        native_width: size.0,
        native_height: size.1,
    })
}

unsafe fn window_text(hwnd: HWND) -> Option<String> {
    let length = unsafe { GetWindowTextLengthW(hwnd) };
    if length <= 0 {
        return None;
    }
    let mut buffer = vec![0u16; length as usize + 1];
    let written = unsafe { GetWindowTextW(hwnd, &mut buffer) };
    (written > 0).then(|| String::from_utf16_lossy(&buffer[..written as usize]))
}

unsafe fn window_class(hwnd: HWND) -> Option<String> {
    let mut buffer = [0u16; 256];
    let written = unsafe { GetClassNameW(hwnd, &mut buffer) };
    (written > 0).then(|| String::from_utf16_lossy(&buffer[..written as usize]))
}

unsafe fn process_name(pid: u32) -> Option<String> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buffer = vec![0u16; 32_768];
    let mut length = buffer.len() as u32;
    let query = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut length,
        )
    };
    let _ = unsafe { CloseHandle(process) };
    query.ok()?;
    let path = String::from_utf16_lossy(&buffer[..length as usize]);
    Path::new(&path).file_name().map(|name| name.to_string_lossy().into_owned()).or(Some(path))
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
    let value: PROPVARIANT = unsafe { store.GetValue(&PKEY_DEVICE_FRIENDLY_NAME) }
        .context("Could not read the audio endpoint name")?;
    let mut buffer = [0u16; 512];
    unsafe { PropVariantToString(&value, &mut buffer) }
        .context("Could not convert the audio endpoint name")?;
    let length = buffer.iter().position(|unit| *unit == 0).unwrap_or(buffer.len());
    Ok(String::from_utf16_lossy(&buffer[..length]))
}

fn encode_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len() * 2);
    for byte in value.as_bytes() {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}
