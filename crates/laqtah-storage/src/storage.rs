//! Atomic settings writes and collision-safe media finalization.
use anyhow::{Context, Result, bail};
use serde::{Serialize, de::DeserializeOwned};
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
#[cfg(windows)]
use std::os::windows::io::AsRawHandle;
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
#[cfg(windows)]
use windows::Win32::Foundation::{ERROR_LOCK_VIOLATION, HANDLE};
#[cfg(windows)]
use windows::Win32::Storage::FileSystem::{
    LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx,
};
#[cfg(windows)]
use windows::Win32::System::IO::OVERLAPPED;

pub fn config_dir() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("LAQTAH_CONFIG_DIR") {
        return Ok(PathBuf::from(path));
    }
    #[cfg(windows)]
    {
        let root = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from))
            .context("APPDATA and LOCALAPPDATA are not set")?;
        Ok(root.join("Laqtah"))
    }
    #[cfg(not(windows))]
    {
        let root = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
            .context("HOME/XDG_CONFIG_HOME is not set")?;
        Ok(root.join("laqtah"))
    }
}
/// Holds an exclusive lock on a file while `change` runs. The lock is released when the file
/// closes, so a crash cannot leave the config or state stuck.
pub fn with_lock<T>(
    lock_path: &Path,
    wait: Duration,
    busy_message: &str,
    change: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let parent = lock_path.parent().context("Lock path has no parent directory")?;
    fs::create_dir_all(parent)?;
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        options.mode(0o600);
    }
    let lock = options.open(lock_path).with_context(|| format!("Open {}", lock_path.display()))?;
    let deadline = Instant::now() + wait;
    while !try_lock(&lock)? {
        if Instant::now() >= deadline {
            bail!("{busy_message}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    change()
}

#[cfg(unix)]
fn try_lock(file: &File) -> Result<bool> {
    // SAFETY: flock receives a live descriptor; closing the file releases this lock.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(true);
    }
    let error = std::io::Error::last_os_error();
    if error.kind() == std::io::ErrorKind::WouldBlock { Ok(false) } else { Err(error.into()) }
}

#[cfg(windows)]
fn try_lock(file: &File) -> Result<bool> {
    let mut overlapped = OVERLAPPED::default();
    let flags = LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY;
    match unsafe { LockFileEx(HANDLE(file.as_raw_handle()), flags, None, 1, 0, &mut overlapped) } {
        Ok(()) => Ok(true),
        Err(error) => {
            let code = error.code().0 as u32 & 0xffff;
            if code == ERROR_LOCK_VIOLATION.0 {
                Ok(false)
            } else {
                Err(std::io::Error::from_raw_os_error(code as i32).into())
            }
        }
    }
}

#[cfg(not(any(unix, windows)))]
fn try_lock(_file: &File) -> Result<bool> {
    Ok(true)
}

pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    serde_json::from_slice(&fs::read(path).with_context(|| format!("Read {}", path.display()))?)
        .with_context(|| format!("Invalid JSON in {}", path.display()))
}
pub fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().context("Missing parent directory")?;
    fs::create_dir_all(parent)?;
    let temp = parent.join(format!(
        ".{}.{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy(),
        new_clip_id()
    ));
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        file.write_all(&serde_json::to_vec_pretty(value)?)?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}
/// Same-filesystem promotion without ever replacing an existing destination.
pub fn promote(temp: &Path, destination: &Path) -> Result<()> {
    fs::hard_link(temp, destination).with_context(|| {
        format!(
            "Could not finalize {}; temporary recording preserved at {}",
            destination.display(),
            temp.display()
        )
    })?;
    fs::remove_file(temp)?;
    Ok(())
}
pub fn contained(root: &Path, path: &Path) -> Result<PathBuf> {
    let root = root.canonicalize()?;
    let path = path.canonicalize()?;
    if !path.starts_with(root) || !path.is_file() {
        bail!("File is outside the selected library/cache");
    }
    Ok(path)
}

/// Builds a clip id that stays the same for the life of the recording.
pub fn new_clip_id() -> String {
    let millis = unix_millis();
    let random = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.subsec_nanos())
        .unwrap_or(0);
    format!("clip-{millis:x}-{random:x}")
}

/// Seconds since the unix epoch.
pub fn unix_seconds() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|duration| duration.as_secs()).unwrap_or(0)
}

/// Milliseconds since the unix epoch.
pub fn unix_millis() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|duration| duration.as_millis()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn promotion_never_replaces_an_existing_file() {
        let root = std::env::temp_dir().join(new_clip_id());
        fs::create_dir(&root).unwrap();
        let source = root.join("source");
        let dest = root.join("dest");
        fs::write(&source, "original").unwrap();
        fs::write(&dest, "keep").unwrap();
        assert!(promote(&source, &dest).is_err());
        assert_eq!(fs::read_to_string(&dest).unwrap(), "keep");
        assert!(source.exists());
        fs::remove_file(source).unwrap();
        fs::remove_file(dest).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
