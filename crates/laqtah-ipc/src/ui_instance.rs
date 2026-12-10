//! One on-demand window process per private runtime, independent of the recorder protocol.
//! Only bounded activation/quit messages cross this socket; core never imports GPUI.
use anyhow::{Context, Result, bail};
use laqtah_storage::config::Paths;
use serde::{Deserialize, Serialize};
use std::{
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{OpenOptionsExt, PermissionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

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

/// Retain until the application event loop has returned, not just until its window closes.
pub struct Instance {
    _lock: File,
    socket: PathBuf,
    messages: Receiver<Request>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Instance {
    /// Forward to the current window, or become the only window owner. Never steal a live lock.
    pub fn claim(destination: Target) -> Result<Option<Self>> {
        Self::claim_in(&Paths::runtime_dir()?, destination)
    }

    fn claim_in(root: &Path, destination: Target) -> Result<Option<Self>> {
        Paths::create_private_dir(root)?;
        let lock = lock_file(root)?;
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            // SAFETY: this descriptor remains live for the lifetime of the window process.
            if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                break;
            }
            if send_in(root, &Request::Open { destination: destination.clone() }).is_ok() {
                return Ok(None);
            }
            if Instant::now() >= deadline {
                bail!("Laqtah's window is still opening or closing. Try opening it again shortly.");
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        let socket = root.join("ui.sock");
        if socket.exists() {
            std::fs::remove_file(&socket)?;
        }
        let listener = UnixListener::bind(&socket)?;
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        let (tx, messages) = mpsc::sync_channel(8);
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = stop.clone();
        let worker =
            std::thread::Builder::new().name("window-control".into()).spawn(move || {
                while !cancelled.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let result = (|| -> Result<()> {
                                stream.set_read_timeout(Some(Duration::from_millis(250)))?;
                                stream.set_write_timeout(Some(Duration::from_millis(250)))?;
                                let mut line = String::new();
                                BufReader::new(stream.try_clone()?)
                                    .take(8193)
                                    .read_line(&mut line)?;
                                if line.len() > 8192 || !line.ends_with('\n') {
                                    bail!("Invalid window request");
                                }
                                let request: Request = serde_json::from_str(&line)?;
                                tx.try_send(request).context("Window control is busy")?;
                                stream.write_all(b"accepted\n")?;
                                Ok(())
                            })();
                            if result.is_err() {
                                let _ = stream.write_all(b"unavailable\n");
                            }
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        Err(_) => break,
                    }
                }
            })?;
        Ok(Some(Self { _lock: lock, socket, messages, stop, worker: Some(worker) }))
    }

    pub fn take_requests(&self) -> impl Iterator<Item = Request> + '_ {
        self.messages.try_iter()
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        let _ = std::fs::remove_file(&self.socket);
    }
}

fn lock_file(root: &Path) -> Result<File> {
    Ok(OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(root.join("ui.lock"))?)
}

fn send_in(root: &Path, request: &Request) -> Result<()> {
    let mut stream = UnixStream::connect(root.join("ui.sock"))?;
    stream.set_read_timeout(Some(Duration::from_millis(500)))?;
    stream.set_write_timeout(Some(Duration::from_millis(500)))?;
    let payload = serde_json::to_vec(request)?;
    if payload.len() > 8191 {
        bail!("Window request is too large");
    }
    stream.write_all(&payload)?;
    stream.write_all(b"\n")?;
    let mut response = String::new();
    BufReader::new(stream).take(64).read_line(&mut response)?;
    if response != "accepted\n" {
        bail!("Laqtah's window did not accept the request");
    }
    Ok(())
}

pub fn activate(destination: Target) -> Result<()> {
    send_in(&Paths::runtime_dir()?, &Request::Open { destination })
}

/// True even during startup/teardown; notification and launch code must not probe by spawning.
pub fn is_open() -> bool {
    Paths::runtime_dir().ok().is_some_and(|root| is_open_in(&root))
}

fn is_open_in(root: &Path) -> bool {
    let Ok(lock) = lock_file(root) else {
        return false;
    };
    // SAFETY: no pointers are retained; an acquired probe lock is released on return.
    (unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }) != 0
}

/// Ask the owned window to persist edits/stop playback, then wait for its process lock.
pub fn close() -> Result<()> {
    let root = Paths::runtime_dir()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while is_open_in(&root) {
        let _ = send_in(&root, &Request::Quit);
        if Instant::now() >= deadline {
            bail!(
                "Laqtah's window did not close. Close the window, then choose Quit Laqtah again."
            );
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_open_activates_one_owner_and_quit_is_separate_from_window_close() {
        let root = std::env::temp_dir().join(laqtah_storage::storage::new_clip_id());
        let instance = Instance::claim_in(&root, Target::Window).unwrap().unwrap();
        assert!(Instance::claim_in(&root, Target::Settings).unwrap().is_none());
        assert!(matches!(
            instance.take_requests().next(),
            Some(Request::Open { destination: Target::Settings })
        ));
        send_in(&root, &Request::Quit).unwrap();
        assert!(matches!(instance.take_requests().next(), Some(Request::Quit)));
        drop(instance);
        assert!(!is_open_in(&root));
        std::fs::remove_dir_all(root).unwrap();
    }
}
