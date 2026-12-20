//! Windows desktop integration: global hotkey, tray, notifications and autostart.
//!
//! These are native Win32/WinRT adapters for the same `DesktopStatus`/`Notice` shapes the Linux
//! backend uses. A Start Menu shortcut carrying the Laqtah AppUserModelID is written on first
//! use so toasts can be shown; clicking one while the controller runs opens the window. Cold
//! activation from a stopped process still needs a registered COM activator.

use crate::controller::Controller;
use anyhow::{Context, Result, bail};
use laqtah_contract::{
    CaptureSettings, CaptureStatus, Command, DesktopStatus, Reply, SaveRequest, SaveShortcut,
};
use laqtah_ipc::ui_instance::Target;
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex, OnceLock, Weak,
    atomic::{AtomicBool, AtomicU8, Ordering},
    mpsc::{self, Receiver, SyncSender},
};
use std::time::Duration;
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{
    ToastDismissedEventArgs, ToastFailedEventArgs, ToastNotification, ToastNotificationManager,
};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, PROPERTYKEY, WPARAM};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, IPersistFile,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
    UnregisterHotKey, VK_F1, VK_F2, VK_F3, VK_F4, VK_F5, VK_F6, VK_F7, VK_F8, VK_F9, VK_F10,
    VK_F11, VK_F12,
};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{
    IShellLinkW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NIM_SETVERSION, NOTIFYICON_VERSION_4, NOTIFYICONDATAW,
    SetCurrentProcessExplicitAppUserModelID, Shell_NotifyIconW, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GWLP_USERDATA, GetCursorPos, GetMessageW, GetWindowLongPtrW, HWND_MESSAGE,
    IDI_APPLICATION, LoadIconW, MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG, PostQuitMessage,
    PostThreadMessageW, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow,
    SetWindowLongPtrW, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TrackPopupMenu,
    TranslateMessage, WINDOW_STYLE, WM_APP, WM_COMMAND, WM_LBUTTONUP, WM_RBUTTONUP, WNDCLASSW,
    WS_EX_TOOLWINDOW,
};
use windows::core::{GUID, HSTRING, IInspectable, Interface, PCWSTR, PWSTR};

const WM_LAQTAH_TRAY: u32 = WM_APP + 1;
/// The AppUserModelID shared by the Start Menu shortcut and the toast notifier.
const TOAST_APP_ID: &str = "Laqtah";
const PKEY_APP_USER_MODEL_ID: PROPERTYKEY =
    PROPERTYKEY { fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3), pid: 5 };
static ACTIVE_TOASTS: OnceLock<Mutex<Vec<ToastNotification>>> = OnceLock::new();
const TRAY_ID: u32 = 1;
const MENU_OPEN: usize = 100;
const MENU_START_STOP: usize = 101;
const MENU_SAVE: usize = 102;
const MENU_QUIT: usize = 103;
static TRAY_HWND: OnceLock<isize> = OnceLock::new();
static TASKBAR_CREATED: OnceLock<u32> = OnceLock::new();

pub struct Shortcut {
    stop: Arc<AtomicBool>,
    thread_id: u32,
    // 0: accepted but not committed, 1: active, 2: closed/replaced.
    activation: Arc<AtomicU8>,
    bindings: Vec<SaveShortcut>,
    error: Option<String>,
    listener: Option<std::thread::JoinHandle<()>>,
}

impl Shortcut {
    pub(crate) fn bindings(&self) -> &[SaveShortcut] {
        &self.bindings
    }

    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(crate) fn activate(&self) -> Result<()> {
        self.activation
            .compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_| anyhow::anyhow!("The shortcut was closed before it could be activated"))?;
        Ok(())
    }
}

impl Drop for Shortcut {
    fn drop(&mut self) {
        self.activation.store(2, Ordering::SeqCst);
        self.stop.store(true, Ordering::Relaxed);
        if self.thread_id != 0 {
            let _ = unsafe {
                PostThreadMessageW(self.thread_id, 0x0012, WPARAM(0), LPARAM(0)) // WM_QUIT
            };
        }
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
    }
}

/// `RegisterHotKey` ids are one-based; index 0 is the primary key.
pub(crate) fn hotkey_id(index: usize) -> i32 {
    index as i32 + 1
}

struct HotkeyState {
    controller: Weak<Controller>,
    /// The clip length for each registered id. A primary key stores `None`.
    seconds: HashMap<i32, Option<u32>>,
}

pub fn shortcut(
    _status: Arc<Mutex<DesktopStatus>>,
    controller: Weak<Controller>,
    stop: Arc<AtomicBool>,
    _configure: bool,
    requested: Vec<SaveShortcut>,
) -> Result<Shortcut> {
    if requested.is_empty() {
        return Ok(Shortcut {
            stop,
            thread_id: 0,
            activation: Arc::new(AtomicU8::new(0)),
            bindings: Vec::new(),
            error: None,
            listener: None,
        });
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let thread_stop = stop.clone();
    let thread_controller = controller.clone();
    let bindings = requested.clone();
    let thread = std::thread::Builder::new().name("laqtah-hotkey".into()).spawn(move || {
        let thread_id = unsafe { GetCurrentThreadId() };
        let class = wide("LaqtahHotkey");
        let module = unsafe { GetModuleHandleW(None) };
        let Ok(module) = module else {
            let _ = tx.send(Err("Could not get the Laqtah module handle".to_string()));
            return;
        };
        let mut wc: WNDCLASSW = unsafe { std::mem::zeroed() };
        wc.lpfnWndProc = Some(hotkey_proc);
        wc.hInstance = HINSTANCE(module.0);
        wc.lpszClassName = PCWSTR(class.as_ptr());
        let _ = unsafe { RegisterClassW(&wc) };
        let window = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                PCWSTR(class.as_ptr()),
                PCWSTR(wide("Laqtah hotkey").as_ptr()),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(HINSTANCE(module.0)),
                None,
            )
        };
        let Ok(window) = window else {
            let _ = tx.send(Err("Could not create the shortcut message window".to_string()));
            return;
        };
        let mut accepted = Vec::new();
        let mut seconds = HashMap::new();
        let mut errors = Vec::new();
        for (index, binding) in bindings.iter().enumerate() {
            let id = hotkey_id(index);
            let (modifiers, virtual_key) = match parse_shortcut(&binding.trigger) {
                Ok(parsed) => parsed,
                Err(error) => {
                    errors.push(format!("{}: {error:#}", binding.trigger));
                    continue;
                }
            };
            match unsafe { RegisterHotKey(Some(window), id, modifiers | MOD_NOREPEAT, virtual_key) }
            {
                Ok(()) => {
                    accepted.push(binding.clone());
                    seconds.insert(id, binding.seconds);
                }
                Err(error) => errors.push(format!(
                    "Windows refused {}: {error}. It may already be used by another application.",
                    binding.trigger
                )),
            }
        }
        if accepted.is_empty() {
            let message = format!(
                "Windows did not register a save key: {}",
                if errors.is_empty() {
                    "no keys were configured".to_string()
                } else {
                    errors.join("; ")
                }
            );
            let _ = tx.send(Err(message));
            unsafe {
                let _ = DestroyWindow(window);
            }
            return;
        }
        let state = Box::new(HotkeyState { controller: thread_controller, seconds });
        unsafe {
            SetWindowLongPtrW(window, GWLP_USERDATA, Box::into_raw(state) as isize);
        }
        let error = (!errors.is_empty())
            .then(|| format!("Some save keys were not registered: {}", errors.join("; ")));
        let _ = tx.send(Ok((thread_id, accepted, error)));
        let mut message: MSG = unsafe { std::mem::zeroed() };
        while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
            unsafe {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            if thread_stop.load(Ordering::Relaxed) {
                break;
            }
        }
        unsafe {
            for id in hotkey_ids(bindings.len()) {
                let _ = UnregisterHotKey(Some(window), id);
            }
            let state = GetWindowLongPtrW(window, GWLP_USERDATA) as *mut HotkeyState;
            if !state.is_null() {
                drop(Box::from_raw(state));
            }
            let _ = DestroyWindow(window);
        }
    })?;

    match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok((thread_id, bindings, error))) => Ok(Shortcut {
            stop,
            thread_id,
            activation: Arc::new(AtomicU8::new(0)),
            bindings,
            error,
            listener: Some(thread),
        }),
        Ok(Err(error)) => {
            stop.store(true, Ordering::Relaxed);
            let _ = thread.join();
            Err(anyhow::anyhow!(error))
        }
        Err(error) => {
            stop.store(true, Ordering::Relaxed);
            let _ = thread.join();
            Err(anyhow::anyhow!("Shortcut registration timed out: {error}"))
        }
    }
}

fn hotkey_ids(count: usize) -> impl Iterator<Item = i32> {
    (0..count).map(hotkey_id)
}

/// The persisted save length, shared with the window's Save button and the tray.
fn preferred_save_seconds() -> Option<u64> {
    laqtah_storage::settings::StoredSettings::load()
        .and_then(|settings| settings.save_seconds)
        .map(u64::from)
}

unsafe extern "system" fn hotkey_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        0x0312 => {
            // WM_HOTKEY
            let state = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const HotkeyState;
            if let Some(state) = unsafe { state.as_ref() }
                && let Some(seconds) = state.seconds.get(&(wparam.0 as i32))
                && let Some(controller) = state.controller.upgrade()
            {
                let seconds = seconds.map(u64::from);
                std::thread::spawn(move || {
                    let _ = controller.handle(Command::SaveClip {
                        request: SaveRequest {
                            request_id: format!(
                                "shortcut-{}",
                                laqtah_media::library::unix_millis()
                            ),
                            seconds,
                        },
                    });
                });
            }
            LRESULT(0)
        }
        0x0010 => {
            // WM_CLOSE
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        0x0002 => {
            // WM_DESTROY
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

fn parse_shortcut(text: &str) -> Result<(HOT_KEY_MODIFIERS, u32)> {
    let mut modifiers = HOT_KEY_MODIFIERS(0);
    let mut key: Option<u32> = None;
    for part in text.split('+').map(str::trim).filter(|part| !part.is_empty()) {
        match part.to_ascii_uppercase().as_str() {
            "CTRL" | "CONTROL" => modifiers |= MOD_CONTROL,
            "SHIFT" => modifiers |= MOD_SHIFT,
            "ALT" => modifiers |= MOD_ALT,
            "WIN" | "META" | "SUPER" => modifiers |= MOD_WIN,
            "F1" => key = Some(VK_F1.0 as u32),
            "F2" => key = Some(VK_F2.0 as u32),
            "F3" => key = Some(VK_F3.0 as u32),
            "F4" => key = Some(VK_F4.0 as u32),
            "F5" => key = Some(VK_F5.0 as u32),
            "F6" => key = Some(VK_F6.0 as u32),
            "F7" => key = Some(VK_F7.0 as u32),
            "F8" => key = Some(VK_F8.0 as u32),
            "F9" => key = Some(VK_F9.0 as u32),
            "F10" => key = Some(VK_F10.0 as u32),
            "F11" => key = Some(VK_F11.0 as u32),
            "F12" => key = Some(VK_F12.0 as u32),
            other if other.len() == 1 && other.chars().all(|c| c.is_ascii_alphanumeric()) => {
                key = Some(other.as_bytes()[0] as u32);
            }
            other => bail!("Windows does not support the shortcut key {other}"),
        }
    }
    let key = key.context("A shortcut needs a non-modifier key")?;
    Ok((modifiers, key))
}

#[derive(Debug, Clone)]
pub enum Notice {
    Saved {
        title: String,
        seconds: f64,
        clip_id: String,
        /// The saved file's containing folder. The WinRT toast below has no action buttons yet:
        /// a "folder" button needs an action-activation COM activator, so opening a clip or its
        /// folder stays in the in-app notice after the toast opens the window.
        #[allow(dead_code)]
        folder: Option<PathBuf>,
    },
    Exported,
    Error {
        message: String,
        always: bool,
    },
    Background {
        recording: bool,
        tray: bool,
    },
    /// A newer release exists. Notify-only: the body carries the release URL.
    UpdateAvailable {
        version: String,
        url: String,
        notes: String,
    },
}

impl Notice {
    fn text(&self) -> (String, String) {
        match self {
            Self::Saved { title, seconds, .. } => (
                format!("Replay saved: {title}"),
                format!("{title} · {seconds:.1} seconds. Open Laqtah to view your replay."),
            ),
            Self::Exported => ("Export ready".into(), "Open Laqtah to view your clips.".into()),
            Self::Error { message, .. } => {
                ("Laqtah needs attention".into(), message.chars().take(500).collect())
            }
            Self::Background { recording, tray } => (
                if *recording {
                    "Laqtah is recording in the background."
                } else {
                    "Laqtah is running in the background."
                }
                .into(),
                if *tray {
                    "You can use the tray icon to save a replay, stop recording, or quit Laqtah."
                        .into()
                } else {
                    "Open Laqtah to save a replay, stop recording, or quit Laqtah.".into()
                },
            ),
            Self::UpdateAvailable { version, url, notes } => {
                let notes = notes.trim();
                let body = if notes.is_empty() {
                    format!("Version {version} is available: {url}")
                } else {
                    format!(
                        "Version {version} is available: {url} - {}",
                        notes.chars().take(200).collect::<String>()
                    )
                };
                (format!("Laqtah {version} is available"), body)
            }
        }
    }

    #[allow(dead_code)]
    fn destination(&self) -> Target {
        match self {
            Self::Saved { clip_id, .. } => Target::Clip(clip_id.clone()),
            _ => Target::Window,
        }
    }
}

pub struct Feedback {
    tx: SyncSender<Notice>,
    rx: Mutex<Option<Receiver<Notice>>>,
    stop: Arc<AtomicBool>,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Feedback {
    pub(crate) fn new() -> Self {
        let (tx, rx) = mpsc::sync_channel(16);
        Self {
            tx,
            rx: Mutex::new(Some(rx)),
            stop: Arc::new(AtomicBool::new(false)),
            worker: Mutex::new(None),
        }
    }

    pub(crate) fn push(&self, notice: Notice) {
        if !self.stop.load(Ordering::SeqCst) {
            let _ = self.tx.try_send(notice);
        }
    }

    pub(crate) fn start(
        &self,
        controller: Weak<Controller>,
        status: Arc<Mutex<DesktopStatus>>,
    ) -> Result<()> {
        let Some(rx) =
            self.rx.lock().map_err(|_| anyhow::anyhow!("Notifications unavailable"))?.take()
        else {
            return Ok(());
        };
        let stop = self.stop.clone();
        let worker =
            std::thread::Builder::new().name("desktop-notifications".into()).spawn(move || {
                let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.ok();
                if let Err(error) = ensure_toast_identity() {
                    eprintln!("Laqtah could not register its toast identity: {error:#}");
                }
                while !stop.load(Ordering::SeqCst) {
                    let notice = match rx.recv_timeout(Duration::from_millis(250)) {
                        Ok(notice) => notice,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    };
                    let (title, body) = notice.text();
                    let result = show_toast(&title, &body, &controller)
                        .or_else(|_| show_balloon(&title, &body));
                    if let Ok(mut status) = status.lock() {
                        match result {
                            Ok(()) => {
                                status.notifications = true;
                                status.notification_error = None;
                            }
                            Err(error) => {
                                status.notifications = false;
                                status.notification_error =
                                    Some(format!("Desktop notifications unavailable: {error:#}"));
                            }
                        }
                    }
                }
            })?;
        *self.worker.lock().map_err(|_| anyhow::anyhow!("Notifications unavailable"))? =
            Some(worker);
        Ok(())
    }

    pub(crate) fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(mut worker) = self.worker.lock()
            && let Some(worker) = worker.take()
        {
            let _ = worker.join();
        }
    }
}

/// Writes the Start Menu shortcut that registers Laqtah's AppUserModelID.
///
/// Windows will not show a toast for an unpackaged app without a shortcut carrying the same
/// AUMID as the notifier. The shortcut also gives the app a stable Start Menu entry.
fn ensure_toast_identity() -> Result<()> {
    let appdata = std::env::var_os("APPDATA").context("APPDATA is not set")?;
    let directory = PathBuf::from(appdata).join("Microsoft/Windows/Start Menu/Programs");
    std::fs::create_dir_all(&directory).context("Could not create the Start Menu folder")?;
    let path = directory.join("Laqtah.lnk");
    let executable = std::env::current_exe().context("Could not resolve the Laqtah executable")?;
    let executable = executable.to_string_lossy().into_owned();
    let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_ALL) }
        .context("Could not create the Laqtah Start Menu shortcut")?;
    unsafe {
        link.SetPath(&HSTRING::from(executable.as_str()))?;
        link.SetDescription(&HSTRING::from("Laqtah game clipper"))?;
        link.SetIconLocation(&HSTRING::from(executable.as_str()), 0)?;
    }
    let store: IPropertyStore = link.cast().context("The shortcut has no property store")?;
    let mut aumid = wide(TOAST_APP_ID);
    let mut value = PROPVARIANT::default();
    unsafe {
        let variant = &mut *value.Anonymous.Anonymous;
        variant.vt = VT_LPWSTR;
        variant.Anonymous.pwszVal = PWSTR(aumid.as_mut_ptr());
        store.SetValue(&PKEY_APP_USER_MODEL_ID, &value)?;
        store.Commit()?;
    }
    let file: IPersistFile = link.cast().context("The shortcut cannot be saved")?;
    unsafe { file.Save(&HSTRING::from(path.to_string_lossy().as_ref()), true) }
        .context("Could not write the Laqtah Start Menu shortcut")?;
    // Give the running process the same identity as the shortcut and notifier, so the taskbar
    // and Action Center group Laqtah under one AUMID instead of the executable path.
    unsafe { SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(TOAST_APP_ID)) }
        .context("Could not set the Laqtah process AppUserModelID")
}

fn show_toast(title: &str, body: &str, controller: &Weak<Controller>) -> Result<()> {
    let xml = format!(
        "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual></toast>",
        xml_escape(title),
        xml_escape(body)
    );
    let document = XmlDocument::new().context("Could not create toast XML")?;
    document.LoadXml(&HSTRING::from(xml)).context("Could not load toast XML")?;
    let notification = ToastNotification::CreateToastNotification(&document)
        .context("Could not create the toast notification")?;
    let weak = controller.clone();
    notification.Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(
        move |_, _| {
            clear_toasts();
            if let Some(controller) = weak.upgrade() {
                std::thread::spawn(move || {
                    let _ = controller.open_ui(Target::Window, None);
                });
            }
            Ok(())
        },
    ))?;
    notification.Dismissed(
        &TypedEventHandler::<ToastNotification, ToastDismissedEventArgs>::new(|_, _| {
            clear_toasts();
            Ok(())
        }),
    )?;
    notification.Failed(&TypedEventHandler::<ToastNotification, ToastFailedEventArgs>::new(
        |_, _| {
            clear_toasts();
            Ok(())
        },
    ))?;
    keep_toast(&notification);
    let notifier =
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(TOAST_APP_ID))
            .context("The Laqtah toast identity is not registered")?;
    notifier.Show(&notification).context("Windows refused the toast notification")
}

/// Keeps the notification object alive while Windows may still deliver its events. The list is
/// bounded because a long session can emit many notices and each object holds a COM reference.
fn keep_toast(notification: &ToastNotification) {
    let list = ACTIVE_TOASTS.get_or_init(|| Mutex::new(Vec::new()));
    if let Ok(mut list) = list.lock() {
        list.push(notification.clone());
        if list.len() > 16 {
            list.remove(0);
        }
    }
}

fn clear_toasts() {
    if let Some(list) = ACTIVE_TOASTS.get()
        && let Ok(mut list) = list.lock()
    {
        list.clear();
    }
}

fn show_balloon(title: &str, body: &str) -> Result<()> {
    let hwnd = TRAY_HWND
        .get()
        .copied()
        .map(|value| HWND(value as *mut c_void))
        .context("The tray icon is unavailable")?;
    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ID,
        uFlags: NIF_INFO,
        ..Default::default()
    };
    copy_wide(&mut data.szInfo, body);
    copy_wide(&mut data.szInfoTitle, title);
    data.dwInfoFlags = NIIF_INFO;
    data.Anonymous.uTimeout = 5000;
    if unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) }.as_bool() {
        Ok(())
    } else {
        bail!("Windows refused the tray balloon")
    }
}

fn xml_escape(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

struct TrayState {
    controller: Weak<Controller>,
}

pub fn tray(
    controller: Weak<Controller>,
    status: Arc<Mutex<DesktopStatus>>,
    stop: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let class = wide("LaqtahTray");
        let Ok(module) = (unsafe { GetModuleHandleW(None) }) else {
            return;
        };
        let mut wc: WNDCLASSW = unsafe { std::mem::zeroed() };
        wc.lpfnWndProc = Some(tray_proc);
        wc.hInstance = HINSTANCE(module.0);
        wc.lpszClassName = PCWSTR(class.as_ptr());
        let _ = unsafe { RegisterClassW(&wc) };
        let Ok(window) = (unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                PCWSTR(class.as_ptr()),
                PCWSTR(wide("Laqtah tray").as_ptr()),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(HINSTANCE(module.0)),
                None,
            )
        }) else {
            return;
        };
        let state = Box::new(TrayState { controller });
        unsafe {
            SetWindowLongPtrW(window, GWLP_USERDATA, Box::into_raw(state) as isize);
        }
        let _ = TRAY_HWND.set(window.0 as isize);
        let taskbar = unsafe { RegisterWindowMessageW(PCWSTR(wide("TaskbarCreated").as_ptr())) };
        let _ = TASKBAR_CREATED.set(taskbar);
        if !add_icon(window) {
            if let Ok(mut status) = status.lock() {
                status.tray = false;
            }
            unsafe {
                let _ = DestroyWindow(window);
            }
            return;
        }
        set_icon_version(window);
        if let Ok(mut status) = status.lock() {
            status.tray = true;
        }
        let mut message: MSG = unsafe { std::mem::zeroed() };
        while !stop.load(Ordering::SeqCst) {
            while unsafe {
                windows::Win32::UI::WindowsAndMessaging::PeekMessageW(
                    &mut message,
                    None,
                    0,
                    0,
                    windows::Win32::UI::WindowsAndMessaging::PM_REMOVE,
                )
            }
            .as_bool()
            {
                unsafe {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            update_tooltip(window);
            std::thread::sleep(Duration::from_millis(250));
        }
        let data = icon_data(window);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
        }
        if let Ok(mut status) = status.lock() {
            status.tray = false;
        }
        unsafe {
            let state = GetWindowLongPtrW(window, GWLP_USERDATA) as *mut TrayState;
            if !state.is_null() {
                drop(Box::from_raw(state));
            }
            let _ = DestroyWindow(window);
        }
    })
}

unsafe extern "system" fn tray_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if TASKBAR_CREATED.get().is_some_and(|created| *created == message) {
        if add_icon(hwnd) {
            set_icon_version(hwnd);
        }
        return LRESULT(0);
    }
    match message {
        WM_LAQTAH_TRAY => {
            let event = lparam.0 as u32 & 0xffff;
            if event == WM_RBUTTONUP || event == WM_LBUTTONUP {
                show_menu(hwnd);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let command = wparam.0 & 0xffff;
            if let Some(state) =
                unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayState).as_ref() }
            {
                run_menu(state, command);
            }
            LRESULT(0)
        }
        0x0010 => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        0x0002 => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

fn show_menu(hwnd: HWND) {
    let state = unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayState).as_ref() };
    let Some(state) = state else {
        return;
    };
    let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
        return;
    };
    let (label, session) = state
        .controller
        .upgrade()
        .and_then(|controller| match controller.handle(Command::Status) {
            Reply::Status { state } => Some((
                status_label(&state),
                state.mode.is_session()
                    || state.settings.as_ref().is_some_and(CaptureSettings::is_session),
            )),
            _ => None,
        })
        .unwrap_or_else(|| ("Connecting to recorder…".into(), false));
    let label = wide(&label);
    unsafe {
        let _ = AppendMenuW(menu, MF_GRAYED, 0, PCWSTR(label.as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, MENU_OPEN, PCWSTR(wide("Open Laqtah").as_ptr()));
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            MENU_START_STOP,
            PCWSTR(wide("Start / stop recording").as_ptr()),
        );
        if session {
            let _ = AppendMenuW(
                menu,
                MF_STRING | MF_GRAYED,
                MENU_SAVE,
                PCWSTR(wide("Save replay · unavailable in full session").as_ptr()),
            );
        } else {
            let _ = AppendMenuW(menu, MF_STRING, MENU_SAVE, PCWSTR(wide("Save replay").as_ptr()));
        }
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, PCWSTR(wide("Quit Laqtah").as_ptr()));
        let mut point = POINT::default();
        let _ = GetCursorPos(&mut point);
        let _ = SetForegroundWindow(hwnd);
        let selected = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_LEFTALIGN | TPM_BOTTOMALIGN,
            point.x,
            point.y,
            None,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
        if selected.0 > 0 {
            run_menu(state, selected.0 as usize);
        }
    }
}

fn run_menu(state: &TrayState, command: usize) {
    let Some(controller) = state.controller.upgrade() else {
        return;
    };
    match command {
        MENU_OPEN => {
            std::thread::spawn(move || {
                if let Err(error) = controller.open_ui(Target::Window, None) {
                    controller.desktop_error(&format!("Could not open Laqtah: {error:#}"));
                }
            });
        }
        MENU_START_STOP => {
            std::thread::spawn(move || {
                let command = match controller.handle(Command::Status) {
                    Reply::Status { state }
                        if matches!(
                            state.status,
                            CaptureStatus::Stopped | CaptureStatus::Failed
                        ) =>
                    {
                        Command::StartConfiguredCapture
                    }
                    _ => Command::StopCapture,
                };
                let _ = controller.handle(command);
            });
        }
        MENU_SAVE => {
            std::thread::spawn(move || {
                let _ = controller.handle(Command::SaveClip {
                    request: SaveRequest {
                        request_id: format!("tray-{}", laqtah_media::library::new_clip_id()),
                        seconds: preferred_save_seconds(),
                    },
                });
            });
        }
        MENU_QUIT => {
            std::thread::spawn(move || {
                let _ = controller.handle(Command::Shutdown);
            });
        }
        _ => {}
    }
}

fn status_label(state: &laqtah_contract::CaptureState) -> String {
    match state.status {
        CaptureStatus::Stopped => "Not recording".into(),
        CaptureStatus::Starting => "Starting recording…".into(),
        CaptureStatus::Filling => "Recording · filling replay".into(),
        CaptureStatus::Ready => "Recording · replay ready".into(),
        CaptureStatus::Recording => "Recording session".into(),
        CaptureStatus::Saving => "Saving replay…".into(),
        CaptureStatus::Failed => "Recording stopped · error".into(),
    }
}

fn add_icon(hwnd: HWND) -> bool {
    let mut data = icon_data(hwnd);
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    data.uCallbackMessage = WM_LAQTAH_TRAY;
    data.hIcon = unsafe { LoadIconW(None, IDI_APPLICATION) }.unwrap_or_default();
    copy_wide(&mut data.szTip, "Laqtah");
    unsafe { Shell_NotifyIconW(NIM_ADD, &data) }.as_bool()
}

/// Opts the icon into `NOTIFYICON_VERSION_4` so taskbar callbacks carry the documented
/// coordinates and event word instead of the legacy packed `wParam`.
fn set_icon_version(hwnd: HWND) {
    let mut data = icon_data(hwnd);
    data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    unsafe {
        let _ = Shell_NotifyIconW(NIM_SETVERSION, &data);
    }
}

fn update_tooltip(hwnd: HWND) {
    let state = unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayState).as_ref() };
    let Some(state) = state else {
        return;
    };
    let label = state
        .controller
        .upgrade()
        .and_then(|controller| match controller.handle(Command::Status) {
            Reply::Status { state } => Some(status_label(&state)),
            _ => None,
        })
        .unwrap_or_else(|| "Laqtah".into());
    let mut data = icon_data(hwnd);
    data.uFlags = NIF_TIP;
    copy_wide(&mut data.szTip, &label);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
    }
}

fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ID,
        ..Default::default()
    }
}

fn copy_wide(target: &mut [u16], value: &str) {
    let encoded: Vec<u16> = value.encode_utf16().collect();
    let length = encoded.len().min(target.len().saturating_sub(1));
    target[..length].copy_from_slice(&encoded[..length]);
    target[length] = 0;
}

/// Adds or removes the per-user autostart value under the Windows Run key.
///
/// The entry starts `controller run`, which keeps the recorder and tray alive without opening a
/// visible window at login.
pub fn set_autostart(enabled: bool) -> Result<()> {
    let exe = std::env::current_exe().context("Could not find the Laqtah executable")?;
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    let mut command = std::process::Command::new("reg");
    if enabled {
        let value = format!("\"{}\" controller run", exe.display());
        command.args(["add", key, "/v", "Laqtah", "/t", "REG_SZ", "/d", value.as_str(), "/f"]);
    } else {
        command.args(["delete", key, "/v", "Laqtah", "/f"]);
    }
    let status = command
        .creation_flags(0x0800_0000)
        .status()
        .context("Could not update the per-user autostart entry")?;
    if status.success() { Ok(()) } else { bail!("Windows refused the per-user autostart update") }
}

use std::os::windows::process::CommandExt;

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_binding_gets_a_unique_register_hot_key_id() {
        assert_eq!(hotkey_id(0), 1);
        assert_eq!(hotkey_id(7), 8);
        assert_ne!(hotkey_id(1), hotkey_id(2));
        assert_eq!(hotkey_ids(3).collect::<Vec<_>>(), vec![1, 2, 3]);
    }

    #[test]
    fn a_hotkey_id_keeps_the_length_of_its_binding() {
        let bindings = [
            SaveShortcut::new("CTRL+SHIFT+F8", None),
            SaveShortcut::new("CTRL+SHIFT+F9", Some(30)),
        ];
        let seconds: HashMap<i32, Option<u32>> = bindings
            .iter()
            .enumerate()
            .map(|(index, binding)| (hotkey_id(index), binding.seconds))
            .collect();
        assert_eq!(seconds.get(&hotkey_id(0)).copied().flatten(), None);
        assert_eq!(seconds.get(&hotkey_id(1)).copied().flatten(), Some(30));
    }

    #[test]
    fn shortcut_text_maps_to_windows_modifiers_and_keys() {
        let (modifiers, key) = parse_shortcut("ctrl+shift+F9").unwrap();
        assert_eq!(modifiers, MOD_CONTROL | MOD_SHIFT);
        assert_eq!(key, VK_F9.0 as u32);
        let (modifiers, key) = parse_shortcut("Win+Alt+K").unwrap();
        assert_eq!(modifiers, MOD_WIN | MOD_ALT);
        assert_eq!(key, 'K' as u32);
        assert!(parse_shortcut("CTRL+SHIFT").is_err(), "a modifier alone is not a key");
        assert!(parse_shortcut("CTRL+Mouse4").is_err(), "unsupported keys are refused");
    }

    #[test]
    fn toast_text_is_xml_escaped() {
        assert_eq!(xml_escape("A & B <tag> \"quote\""), "A &amp; B &lt;tag&gt; &quot;quote&quot;");
    }

    #[test]
    fn tray_and_notice_labels_name_the_real_capture_state() {
        let mut state = laqtah_contract::CaptureState {
            status: CaptureStatus::Recording,
            mode: laqtah_contract::CaptureMode::Session,
            settings: None,
            buffer_seconds: 300,
            available_seconds_estimate: 10,
            started_at_unix: Some(1),
            last_saved: None,
            error: None,
            detected_game: None,
        };
        assert_eq!(status_label(&state), "Recording session");
        state.status = CaptureStatus::Saving;
        assert_eq!(status_label(&state), "Saving replay…");
        state.status = CaptureStatus::Failed;
        assert_eq!(status_label(&state), "Recording stopped · error");

        let saved = Notice::Saved {
            title: "Laqtah 2026-12-11".into(),
            seconds: 12.5,
            clip_id: "clip".into(),
            folder: None,
        };
        let (title, body) = saved.text();
        assert!(title.starts_with("Replay saved:"), "{title}");
        assert!(body.contains("12.5 seconds"), "{body}");
    }
}
