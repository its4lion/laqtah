//! Windows single-window instance: a named mutex plus a private named pipe.
//!
//! This mirrors the Unix window-control socket. The controller owns the recorder single instance;
//! this gate makes sure a second UI process forwards Open/Quit to the first window instead of
//! opening a duplicate.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::io::{FromRawHandle, IntoRawHandle};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, SyncSender},
};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_PIPE_CONNECTED, GetLastError, HANDLE, HLOCAL,
    LocalFree,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{CreateMutexW, OpenMutexW, SYNCHRONIZATION_ACCESS_RIGHTS};
use windows::core::{PCWSTR, w};

const MUTEX_NAME: &str = r"Local\Laqtah.Ui";
const PIPE_NAME: &str = r"\\.\pipe\laqtah-ui";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "target", content = "clip_id", rename_all = "snake_case")]
pub enum Target {
    Window,
    Clips,
    Settings,
    Clip(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Open { destination: Target },
    Quit,
}

/// Retain until the application event loop has returned.
pub struct Instance {
    mutex: isize,
    messages: Receiver<Request>,
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Instance {
    pub fn claim(destination: Target) -> Result<Option<Self>> {
        let name = wide(MUTEX_NAME);
        let mutex = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }
            .context("Could not create the window instance mutex")?;
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            let _ = unsafe { CloseHandle(mutex) };
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                if send_in(&Request::Open { destination: destination.clone() }).is_ok() {
                    return Ok(None);
                }
                if Instant::now() >= deadline {
                    bail!(
                        "Laqtah's window is still opening or closing. Try opening it again shortly."
                    );
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }

        let pipe = create_pipe()?;
        let (tx, messages) = mpsc::sync_channel(8);
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let thread = std::thread::Builder::new()
            .name("window-control".into())
            .spawn(move || serve(pipe, tx, worker_stop))?;
        Ok(Some(Self { mutex: mutex.0 as isize, messages, stop, worker: Some(thread) }))
    }

    pub fn take_requests(&self) -> impl Iterator<Item = Request> + '_ {
        self.messages.try_iter()
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Unblock a worker waiting in ConnectNamedPipe. The worker notices `stop` after the
        // request and exits; if the pipe is not ready yet the process is exiting anyway.
        let _ = send_in(&Request::Quit);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        let _ = unsafe { CloseHandle(HANDLE(self.mutex as *mut std::ffi::c_void)) };
    }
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

fn create_pipe() -> Result<isize> {
    let name = wide(PIPE_NAME);
    let security = PipeSecurity::new()?;
    let pipe = unsafe {
        CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            64 * 1024,
            64 * 1024,
            0,
            Some(&security.attributes),
        )
    };
    if pipe.is_invalid() {
        bail!("Could not create the window named pipe: {}", windows::core::Error::from_thread());
    }
    Ok(pipe.0 as isize)
}

fn serve(pipe: isize, tx: SyncSender<Request>, stop: Arc<AtomicBool>) {
    let pipe = HANDLE(pipe as *mut std::ffi::c_void);
    while !stop.load(Ordering::SeqCst) {
        if let Err(error) = unsafe { ConnectNamedPipe(pipe, None) } {
            let code = error.code().0 as u32 & 0xffff;
            if code != ERROR_PIPE_CONNECTED.0 {
                break;
            }
        }
        let file = unsafe { File::from_raw_handle(pipe.0) };
        let result = (|| -> Result<()> {
            let mut reader = BufReader::new(file.try_clone()?);
            let mut line = String::new();
            reader.by_ref().take(8193).read_line(&mut line)?;
            if line.len() > 8192 || !line.ends_with('\n') {
                bail!("Invalid window request");
            }
            let request: Request = serde_json::from_str(&line)?;
            tx.send(request).map_err(|_| anyhow::anyhow!("Window control is closed"))?;
            let mut writer = file.try_clone()?;
            writer.write_all(b"accepted\n")?;
            Ok(())
        })();
        let _ = result;
        let raw = file.into_raw_handle();
        let _ = unsafe { DisconnectNamedPipe(HANDLE(raw)) };
    }
}

fn send_in(request: &Request) -> Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(PIPE_NAME)
        .context("Laqtah's window is not listening")?;
    let payload = serde_json::to_vec(request)?;
    if payload.len() > 8191 {
        bail!("Window request is too large");
    }
    file.write_all(&payload)?;
    file.write_all(b"\n")?;
    file.flush()?;
    let mut response = String::new();
    BufReader::new(file).take(64).read_line(&mut response)?;
    if response != "accepted\n" {
        bail!("Laqtah's window did not accept the request");
    }
    Ok(())
}

pub fn activate(destination: Target) -> Result<()> {
    send_in(&Request::Open { destination })
}

pub fn is_open() -> bool {
    let name = wide(MUTEX_NAME);
    let ok = unsafe {
        OpenMutexW(SYNCHRONIZATION_ACCESS_RIGHTS(0x0010_0000), false, PCWSTR(name.as_ptr()))
    };
    let Ok(handle) = ok else {
        return false;
    };
    let _ = unsafe { CloseHandle(handle) };
    true
}

pub fn close() -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while is_open() {
        let _ = send_in(&Request::Quit);
        if Instant::now() >= deadline {
            bail!(
                "Laqtah's window did not close. Close the window, then choose Quit Laqtah again."
            );
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    Ok(())
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}
