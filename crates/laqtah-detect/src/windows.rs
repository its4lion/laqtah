//! Windows foreground-window detection.
//!
//! This is deliberately a poll of the foreground window rather than a keyboard or input hook.
//! It reports metadata only; a locked desktop or an inaccessible process simply yields no name.

use anyhow::{Result, bail};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, HWND};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId,
};

const EXCLUDED: &[&str] = &[
    "chrome",
    "chromium",
    "firefox",
    "telegram",
    "whatsapp",
    "discord",
    "vesktop",
    "spotify",
    "explorer",
    "notepad",
    "code",
    "devenv",
    "windowsterminal",
    "cmd",
    "powershell",
    "taskmgr",
    "systemsettings",
    "applicationframehost",
    "searchhost",
    "shellexperiencehost",
];
const EXCLUDED_EXACT: &[&str] = &["laqtah", "laqtah.exe", "steam", "steam.exe"];

/// Turns a process/class and title into a game name.
pub fn classify(class: &str, caption: &str) -> Option<String> {
    let class = class.trim();
    let caption = caption.trim();
    if class.is_empty() {
        return None;
    }
    let lower = class.to_lowercase();
    if lower.starts_with("steam_app_") {
        return (!caption.is_empty()).then(|| caption.to_string());
    }
    if EXCLUDED.iter().any(|name| lower.contains(name))
        || EXCLUDED_EXACT.iter().any(|name| *name == lower)
    {
        return None;
    }
    if !caption.is_empty() {
        return Some(caption.to_string());
    }
    Some(title_words(&lower))
}

fn title_words(text: &str) -> String {
    text.replace(['-', '_', '.'], " ")
        .split(' ')
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The name shared between the detection thread and the controller.
pub type Shared = Arc<Mutex<Option<String>>>;

pub fn current(shared: &Shared) -> Option<String> {
    shared.lock().ok().and_then(|name| name.clone()).filter(|name| !name.trim().is_empty())
}

pub fn snapshot(shared: &Shared) -> Option<String> {
    current(shared)
}

/// Polls the foreground window until the controller asks the detector to stop.
pub fn serve(shared: Shared, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::SeqCst) {
        match foreground() {
            Ok((process, caption)) => {
                let name = classify(&process, &caption);
                if let Ok(mut slot) = shared.lock() {
                    *slot = name;
                }
            }
            Err(_) => {
                if let Ok(mut slot) = shared.lock() {
                    *slot = None;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn foreground() -> Result<(String, String)> {
    let hwnd: HWND = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        bail!("No foreground window");
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 || pid == std::process::id() {
        bail!("The foreground window belongs to Laqtah or has no process");
    }
    let process = process_name(pid)?;
    let mut caption_buffer = [0u16; 1024];
    let written = unsafe { GetWindowTextW(hwnd, &mut caption_buffer) };
    let caption = if written > 0 {
        String::from_utf16_lossy(&caption_buffer[..written as usize])
    } else {
        String::new()
    };
    let mut class_buffer = [0u16; 256];
    let class_written = unsafe { GetClassNameW(hwnd, &mut class_buffer) };
    let class = if class_written > 0 {
        String::from_utf16_lossy(&class_buffer[..class_written as usize])
    } else {
        process.clone()
    };
    // Windows game classes are often generic; prefer the process name for classification and
    // keep the window caption as the human-readable title.
    let _ = class;
    Ok((process, caption))
}

fn process_name(pid: u32) -> Result<String> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
        .map_err(|error| anyhow::anyhow!("Could not open the foreground process: {error}"))?;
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
    query.map_err(|error| anyhow::anyhow!("Could not read the foreground process: {error}"))?;
    let path = String::from_utf16_lossy(&buffer[..length as usize]);
    Ok(Path::new(&path).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or(path))
}
