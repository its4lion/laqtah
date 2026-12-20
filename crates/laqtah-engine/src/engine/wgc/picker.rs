//! Resolution of the persisted capture target.
//!
//! A target id is stable across processes; raw `HWND`/`HMONITOR` values are not. Windows are
//! identified by executable basename, window class and title encoded as hex components. At
//! start the live list is resolved again and must match exactly. If it does not, the start fails
//! with the label the user selected; this module never falls back to the primary monitor or to a
//! different window.

use anyhow::{Context, Result, bail};
use std::ffi::c_void;
use std::path::Path;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GA_ROOT, GWL_EXSTYLE, GetAncestor, GetClassNameW, GetWindowLongPtrW,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
    WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL as CoreBool, PCWSTR, PWSTR};

/// A resolved WGC target. Handles are stored as integers so the value can cross the worker and
/// capture thread boundary without sending a raw pointer.
#[derive(Clone, Debug)]
pub(super) enum Target {
    Window { hwnd: isize, label: String },
    Monitor { hmonitor: isize, label: String, width: u32, height: u32 },
}

impl Target {
    pub(super) fn label(&self) -> &str {
        match self {
            Self::Window { label, .. } | Self::Monitor { label, .. } => label,
        }
    }
}

/// One window offered by the picker.
#[derive(Clone, Debug)]
pub(super) struct WindowTarget {
    pub(super) hwnd: isize,
    pub(super) id: String,
    pub(super) label: String,
    pub(super) process: String,
    pub(super) class: String,
    pub(super) title: String,
}

/// One monitor offered by the picker.
#[derive(Clone, Debug)]
pub(super) struct MonitorTarget {
    pub(super) hmonitor: isize,
    pub(super) id: String,
    pub(super) label: String,
    pub(super) device: String,
    pub(super) width: u32,
    pub(super) height: u32,
}

/// Resolves a persisted id against a fresh enumeration.
pub(super) fn resolve(target_id: &str) -> Result<Target> {
    if let Some(rest) = target_id.strip_prefix("window:") {
        let (process, class, title) = decode_window_id(rest)
            .with_context(|| format!("The saved window target {target_id} is not a valid id"))?;
        let windows = windows()?;
        let matches: Vec<_> = windows
            .into_iter()
            .filter(|window| {
                window.process.eq_ignore_ascii_case(&process)
                    && window.class == class
                    && window.title == title
            })
            .collect();
        return match matches.as_slice() {
            [window] => Ok(Target::Window { hwnd: window.hwnd, label: window.label.clone() }),
            [] => bail!(
                "The window {process} ({title}) is not open. Choose another window or display."
            ),
            _ => bail!(
                "Several windows match {process} ({title}). Close the duplicate or choose another window."
            ),
        };
    }

    if let Some(rest) = target_id.strip_prefix("monitor:") {
        let device = decode_component(rest)
            .with_context(|| format!("The saved display target {target_id} is not a valid id"))?;
        let monitors = monitors()?;
        return match monitors.into_iter().find(|monitor| monitor.device == device) {
            Some(monitor) => Ok(Target::Monitor {
                hmonitor: monitor.hmonitor,
                label: monitor.label,
                width: monitor.width,
                height: monitor.height,
            }),
            None => bail!(
                "The display {device} is not connected. Reconnect it or choose another display."
            ),
        };
    }

    bail!("The saved capture target {target_id} is not a Windows window or display id")
}

/// Lists all selectable windows. This is also the helper a future `laqtah-capabilities`
/// Windows backend should use rather than reimplementing the filter.
pub(super) fn windows() -> Result<Vec<WindowTarget>> {
    let mut found: Vec<WindowTarget> = Vec::new();
    let data = LPARAM(&mut found as *mut Vec<WindowTarget> as isize);
    unsafe {
        EnumWindows(Some(enum_window), data).context("Could not enumerate desktop windows")?;
    }
    found.sort_by(|left, right| left.label.cmp(&right.label));
    Ok(found)
}

/// Lists all connected monitors.
pub(super) fn monitors() -> Result<Vec<MonitorTarget>> {
    let mut found: Vec<MonitorTarget> = Vec::new();
    let data = LPARAM(&mut found as *mut Vec<MonitorTarget> as isize);
    unsafe {
        EnumDisplayMonitors(None, None, Some(enum_monitor), data).ok().context(
            "Could not enumerate displays; this Windows session may have no interactive desktop",
        )?;
    }
    found.sort_by(|left, right| left.label.cmp(&right.label));
    Ok(found)
}

pub(super) fn window_id(process: &str, class: &str, title: &str) -> String {
    format!(
        "window:{}:{}:{}",
        encode_component(process),
        encode_component(class),
        encode_component(title)
    )
}

pub(super) fn monitor_id(device: &str) -> String {
    format!("monitor:{}", encode_component(device))
}

fn decode_window_id(rest: &str) -> Result<(String, String, String)> {
    let mut parts = rest.splitn(3, ':');
    let process = parts.next().context("missing process")?;
    let class = parts.next().context("missing window class")?;
    let title = parts.next().context("missing window title")?;
    Ok((decode_component(process)?, decode_component(class)?, decode_component(title)?))
}

fn encode_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len() * 2);
    for byte in value.as_bytes() {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn decode_component(value: &str) -> Result<String> {
    anyhow::ensure!(value.len().is_multiple_of(2), "component is not hex encoded");
    let mut bytes = Vec::with_capacity(value.len() / 2);
    for pair in value.as_bytes().as_chunks::<2>().0 {
        let pair = std::str::from_utf8(pair)?;
        bytes.push(u8::from_str_radix(pair, 16)?);
    }
    Ok(String::from_utf8(bytes)?)
}

unsafe extern "system" fn enum_window(hwnd: HWND, data: LPARAM) -> CoreBool {
    let found = unsafe { &mut *(data.0 as *mut Vec<WindowTarget>) };
    if let Some(window) = unsafe { inspect_window(hwnd) } {
        found.push(window);
    }
    CoreBool(1)
}

unsafe fn inspect_window(hwnd: HWND) -> Option<WindowTarget> {
    if !unsafe { IsWindowVisible(hwnd).as_bool() } {
        return None;
    }
    if unsafe { GetAncestor(hwnd, GA_ROOT) } != hwnd {
        return None;
    }
    let ex_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    if ex_style & WS_EX_TOOLWINDOW.0 != 0 {
        return None;
    }

    let mut cloaked = 0u32;
    let cloaked_result = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            std::mem::size_of::<u32>() as u32,
        )
    };
    if cloaked_result.is_ok() && cloaked != 0 {
        return None;
    }

    let title = unsafe { window_text(hwnd) }?;
    if title.trim().is_empty() {
        return None;
    }
    let class = unsafe { window_class(hwnd) }?;
    if is_shell_window(&class) {
        return None;
    }

    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == std::process::id() {
        return None;
    }
    let process = unsafe { process_name(pid) }?;
    if is_laqtah_process(&process) {
        return None;
    }

    let label = format!("{title} — {process}");
    Some(WindowTarget {
        hwnd: hwnd.0 as isize,
        id: window_id(&process, &class, &title),
        label,
        process,
        class,
        title,
    })
}

unsafe fn window_text(hwnd: HWND) -> Option<String> {
    let length = unsafe { GetWindowTextLengthW(hwnd) };
    if length <= 0 {
        return None;
    }
    let mut buffer = vec![0u16; length as usize + 1];
    let written = unsafe { GetWindowTextW(hwnd, &mut buffer) };
    if written <= 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buffer[..written as usize]))
}

unsafe fn window_class(hwnd: HWND) -> Option<String> {
    let mut buffer = [0u16; 256];
    let written = unsafe { GetClassNameW(hwnd, &mut buffer) };
    if written <= 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buffer[..written as usize]))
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

fn is_shell_window(class: &str) -> bool {
    matches!(
        class,
        "Progman"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "WorkerW"
            | "Windows.UI.Core.CoreWindow"
    )
}

fn is_laqtah_process(process: &str) -> bool {
    process.eq_ignore_ascii_case("laqtah.exe")
}

unsafe extern "system" fn enum_monitor(
    monitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut windows::Win32::Foundation::RECT,
    data: LPARAM,
) -> CoreBool {
    let found = unsafe { &mut *(data.0 as *mut Vec<MonitorTarget>) };
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    let result =
        unsafe { GetMonitorInfoW(monitor, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO) };
    if result.as_bool() {
        let device = String::from_utf16_lossy(
            &info.szDevice[..info.szDevice.iter().position(|unit| *unit == 0).unwrap_or(0)],
        );
        if !device.is_empty() {
            let width =
                (info.monitorInfo.rcMonitor.right - info.monitorInfo.rcMonitor.left).max(0) as u32;
            let height =
                (info.monitorInfo.rcMonitor.bottom - info.monitorInfo.rcMonitor.top).max(0) as u32;
            let short = device.trim_start_matches(r"\\.\");
            found.push(MonitorTarget {
                hmonitor: monitor.0 as isize,
                id: monitor_id(&device),
                label: format!("{short} ({width}x{height})"),
                device,
                width,
                height,
            });
        }
    }
    CoreBool(1)
}

/// Converts a Rust string to a null-terminated UTF-16 buffer.
pub(super) fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A `PCWSTR` that borrows a wide buffer for the duration of a Windows call.
pub(super) fn pcwstr(value: &[u16]) -> PCWSTR {
    PCWSTR::from_raw(value.as_ptr())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip_components() {
        let id = window_id("game.exe", "GameWindow", "A: B; C");
        let (process, class, title) =
            decode_window_id(id.strip_prefix("window:").unwrap()).unwrap();
        assert_eq!(process, "game.exe");
        assert_eq!(class, "GameWindow");
        assert_eq!(title, "A: B; C");
    }
}
