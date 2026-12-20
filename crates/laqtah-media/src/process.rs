//! Bounded, cancellable subprocess output. Every spawned helper is killed/reaped on unwind too.
use anyhow::{Context, Result, bail};
use std::{
    io::Read,
    ops::{Deref, DerefMut},
    process::{Child, Command, Output, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

pub(crate) struct OwnedChild(Child);
impl OwnedChild {
    pub(crate) fn spawn(command: &mut Command) -> Result<Self> {
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::process::CommandExt;
            let parent = std::process::id() as libc::pid_t;
            // SAFETY: only async-signal-safe syscalls run between fork and exec. Media
            // helpers cannot survive a controller crash, including the fork/prctl race.
            unsafe {
                command.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::getppid() != parent {
                        return Err(std::io::Error::from_raw_os_error(libc::ECHILD));
                    }
                    Ok(())
                });
            }
        }
        Ok(Self(command.spawn()?))
    }
}
impl Deref for OwnedChild {
    type Target = Child;
    fn deref(&self) -> &Child {
        &self.0
    }
}
impl DerefMut for OwnedChild {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.0
    }
}
impl Drop for OwnedChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn drain(mut pipe: impl Read, limit: usize) -> Vec<u8> {
    let mut result = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        match pipe.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                let keep = count.min(limit.saturating_sub(result.len()));
                result.extend_from_slice(&buffer[..keep]);
            }
        }
    }
    result
}

pub(crate) fn output(
    command: &mut Command,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<Output> {
    if cancel.load(Ordering::SeqCst) {
        bail!("Media job cancelled; originals untouched");
    }
    let mut child = OwnedChild::spawn(
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()),
    )?;
    let stdout = child.stdout.take().context("Missing helper output")?;
    let stderr = child.stderr.take().context("Missing helper errors")?;
    let stdout = std::thread::spawn(move || drain(stdout, 16 * 1024 * 1024));
    let stderr = std::thread::spawn(move || drain(stderr, 65536));
    let deadline = Instant::now() + timeout;
    let result = loop {
        if cancel.load(Ordering::SeqCst) {
            break Err(anyhow::anyhow!("Media job cancelled; originals untouched"));
        }
        if Instant::now() >= deadline {
            break Err(anyhow::anyhow!("Media helper timed out"));
        }
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Err(error) => break Err(error.into()),
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let stdout = stdout.join().map_err(|_| anyhow::anyhow!("Media output reader stopped"))?;
    let stderr = stderr.join().map_err(|_| anyhow::anyhow!("Media error reader stopped"))?;
    Ok(Output { status: result?, stdout, stderr })
}

pub fn bounded_output(command: &mut Command) -> Result<Output> {
    output(command, &AtomicBool::new(false), Duration::from_secs(15))
}
