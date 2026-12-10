//! The file-backed encoded replay ring for fragmented MP4.
//!
//! `DiskRing` appends complete `moof` + `mdat` fragments to one temporary file and keeps only
//! a bounded index in memory: offset, length, start time, duration and keyframe state. The
//! fragment area is a circular byte buffer of exactly `max_bytes`. Once the newest fragment
//! reaches the end, the next write wraps to the start and reuses the space released by entries
//! evicted for the duration or byte limit. That keeps the file under the configured cap without
//! copying live fragments while capture is running.
//!
//! The init segment (`ftyp` + `moov`) stays in memory. It is small, arrives before the first
//! fragment and every save starts with it. A snapshot streams the init segment and only the
//! selected entry ranges to a `.part` file in the inbox; the existing remux, probe and atomic
//! rename path then runs unchanged.
//!
//! Disk replay is deliberately restricted to the fragmented-MP4 codecs (H.264, HEVC and AV1).
//! The Matroska ring used by VP8/VP9 has no file-backed variant yet, and silently substituting
//! RAM or another container would break the user's storage choice.

use anyhow::{Context, Result, bail};
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Prefix of a session's disk replay file. The start-of-session sweep removes leftovers whose
/// name contains this prefix; saved recordings never use it.
pub(crate) const REPLAY_FILE_PREFIX: &str = ".laqtah-replay-";

/// Free space kept beyond the ring's byte cap for the save snapshot and filesystem metadata.
const PREFLIGHT_HEADROOM_BYTES: u64 = 16 * 1024 * 1024;

/// Size of the bounded copy buffer used while writing a snapshot from the ring file.
const COPY_CHUNK_BYTES: usize = 256 * 1024;

/// One complete encoded fragment stored in the circular file.
#[derive(Debug)]
struct Entry {
    /// Byte offset in the ring file. A fragment may cross the end of the circular area.
    offset: u64,
    length: usize,
    /// Decode time of the fragment's first sample, kept as index metadata for diagnostics.
    #[allow(dead_code)]
    start_seconds: f64,
    duration_seconds: f64,
    keyframe: bool,
}

/// A bounded index over the encoded fragments in a temporary circular file.
#[derive(Debug)]
pub(crate) struct DiskRing {
    /// `None` after cleanup so the file handle is gone before the path is removed (Windows).
    file: Option<File>,
    path: PathBuf,
    init: Vec<u8>,
    entries: VecDeque<Entry>,
    max_seconds: f64,
    max_bytes: usize,
    retained_seconds: f64,
    retained_bytes: usize,
    /// Next byte offset for an append, in `0..max_bytes`.
    cursor: u64,
}

impl DiskRing {
    /// Creates the session's temporary ring file.
    ///
    /// `free_bytes` is the free space of the volume that holds `path`. Production passes the
    /// value read from the OS; tests can pass `None` to skip the check or an explicit value to
    /// exercise the refusal. A failed preflight or create leaves no file behind.
    pub(crate) fn create(
        path: PathBuf,
        max_seconds: u32,
        max_bytes: usize,
        free_bytes: Option<u64>,
    ) -> Result<Self> {
        let max_bytes = max_bytes.max(1);
        preflight(&path, max_bytes, free_bytes)?;
        let file =
            OpenOptions::new().create_new(true).read(true).write(true).open(&path).with_context(
                || format!("Could not create the disk replay buffer at {}", path.display()),
            )?;
        Ok(Self {
            file: Some(file),
            path,
            init: Vec::new(),
            entries: VecDeque::new(),
            max_seconds: max_seconds.max(1) as f64,
            max_bytes,
            retained_seconds: 0.0,
            retained_bytes: 0,
            cursor: 0,
        })
    }

    #[cfg(test)]
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Stores the immutable fragmented-MP4 init segment. It must arrive before any fragment.
    pub(crate) fn set_init(&mut self, init: &[u8]) -> Result<()> {
        if !self.entries.is_empty() {
            bail!("The replay init segment changed after disk fragments were written");
        }
        self.init.clear();
        self.init.extend_from_slice(init);
        Ok(())
    }

    /// Appends one complete fragment, evicting the oldest index entries until the duration and
    /// byte limits allow it. No fragments are copied or compacted during the append.
    pub(crate) fn push(
        &mut self,
        bytes: &[u8],
        start_seconds: f64,
        duration_seconds: f64,
        keyframe: bool,
    ) -> Result<()> {
        let length = bytes.len();
        if length > self.max_bytes {
            bail!(
                "A {} MB replay fragment does not fit the {} MB disk replay budget. Lower the \
                 video bitrate or replay duration, or choose RAM storage.",
                megabytes(length as u64),
                megabytes(self.max_bytes as u64)
            );
        }
        let duration_seconds = duration_seconds.max(0.01);
        // The newest fragment is always kept, even when it alone exceeds a soft limit, matching
        // the in-memory ring. `length > max_bytes` is already refused above, so the byte cap
        // itself is never exceeded.
        while !self.entries.is_empty()
            && self.retained_seconds + duration_seconds > self.max_seconds
        {
            self.drop_front();
        }
        while !self.entries.is_empty() && self.retained_bytes + length > self.max_bytes {
            self.drop_front();
        }

        let file = self.file.as_ref().context("The disk replay buffer is closed")?;
        write_circular(file, self.cursor, self.max_bytes, bytes).with_context(|| {
            format!("Could not append to the disk replay buffer at {}", self.path.display())
        })?;
        self.entries.push_back(Entry {
            offset: self.cursor,
            length,
            start_seconds,
            duration_seconds,
            keyframe,
        });
        self.retained_seconds += duration_seconds;
        self.retained_bytes += length;
        self.cursor = advance(self.cursor, length, self.max_bytes);
        Ok(())
    }

    /// Refines the newest fragment's duration when the next fragment's timestamp arrives.
    /// Only the index changes; no file I/O is needed.
    pub(crate) fn adjust_last_duration(&mut self, duration_seconds: f64) {
        if let Some(entry) = self.entries.back_mut() {
            let previous = entry.duration_seconds;
            entry.duration_seconds = duration_seconds.max(0.01);
            self.retained_seconds =
                (self.retained_seconds - previous + entry.duration_seconds).max(0.0);
            while self.entries.len() > 1 && self.retained_seconds > self.max_seconds {
                self.drop_front();
            }
        }
    }

    pub(crate) fn retained_seconds(&self) -> f64 {
        self.retained_seconds
    }

    #[cfg(test)]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.retained_bytes
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Builds the snapshot in memory. Production saves use [`Self::write_snapshot`]; this is
    /// kept for tests and small diagnostics.
    pub(crate) fn snapshot(&self, seconds: Option<u64>) -> Result<Option<Vec<u8>>> {
        let Some((start, end)) = self.window(seconds) else {
            return Ok(None);
        };
        let mut output = Vec::with_capacity(
            self.init.len()
                + self
                    .entries
                    .iter()
                    .skip(start)
                    .take(end - start)
                    .map(|e| e.length)
                    .sum::<usize>(),
        );
        output.extend_from_slice(&self.init);
        for entry in self.entries.iter().skip(start).take(end - start) {
            output.extend_from_slice(&self.read_entry(entry)?);
        }
        Ok(Some(output))
    }

    /// Writes the init segment and the selected fragments to `output`, reading the ring file in
    /// bounded chunks instead of materializing the whole history in memory. Returns the number
    /// of bytes written, or `None` while no complete fragment exists. A failed write removes the
    /// partial snapshot so it can never be mistaken for a saved file.
    pub(crate) fn write_snapshot(
        &self,
        seconds: Option<u64>,
        output: &Path,
    ) -> Result<Option<u64>> {
        let Some((start, end)) = self.window(seconds) else {
            return Ok(None);
        };
        let mut file =
            OpenOptions::new().write(true).create_new(true).open(output).with_context(|| {
                format!("Could not create the replay snapshot at {}", output.display())
            })?;
        let result = (|| -> Result<u64> {
            use std::io::Write;
            file.write_all(&self.init)?;
            let mut total = self.init.len() as u64;
            let mut chunk = vec![0u8; COPY_CHUNK_BYTES];
            for entry in self.entries.iter().skip(start).take(end - start) {
                let mut remaining = entry.length;
                let mut offset = entry.offset;
                while remaining > 0 {
                    let take = remaining.min(chunk.len());
                    self.read_circular(offset, &mut chunk[..take])?;
                    file.write_all(&chunk[..take])?;
                    offset = advance(offset, take, self.max_bytes);
                    remaining -= take;
                    total += take as u64;
                }
            }
            file.flush()?;
            Ok(total)
        })();
        match result {
            Ok(total) => Ok(Some(total)),
            Err(error) => {
                drop(file);
                let _ = std::fs::remove_file(output);
                Err(error).with_context(|| {
                    format!("Could not write the replay snapshot at {}", output.display())
                })
            }
        }
    }

    /// Closes and removes the temporary file. Idempotent, and also called from `Drop`.
    pub(crate) fn cleanup(&mut self) -> Result<()> {
        self.file.take();
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error).with_context(|| {
                format!("Could not remove the disk replay buffer at {}", self.path.display())
            }),
        }
    }

    /// Returns `(start, end)` indexes for the newest entries covering `seconds`, plus the
    /// keyframe fragment immediately before the cutoff when the first selected entry is not a
    /// keyframe.
    fn window(&self, seconds: Option<u64>) -> Option<(usize, usize)> {
        if self.entries.is_empty() || self.init.is_empty() {
            return None;
        }
        let wanted = seconds.map(|value| value as f64).unwrap_or(self.max_seconds);
        select_window(&self.entries, wanted, |entry| entry.duration_seconds, |entry| entry.keyframe)
    }

    fn read_entry(&self, entry: &Entry) -> Result<Vec<u8>> {
        let mut output = vec![0u8; entry.length];
        self.read_circular(entry.offset, &mut output)?;
        Ok(output)
    }

    fn read_circular(&self, offset: u64, output: &mut [u8]) -> Result<()> {
        let file = self.file.as_ref().context("The disk replay buffer is closed")?;
        read_circular(file, offset, self.max_bytes, output).with_context(|| {
            format!("Could not read the disk replay buffer at {}", self.path.display())
        })
    }

    fn drop_front(&mut self) {
        if let Some(entry) = self.entries.pop_front() {
            self.retained_seconds = (self.retained_seconds - entry.duration_seconds).max(0.0);
            self.retained_bytes = self.retained_bytes.saturating_sub(entry.length);
        }
    }

    #[cfg(test)]
    fn fragment_count(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    fn fragment_ranges(&self) -> Vec<(u64, usize, bool)> {
        self.entries.iter().map(|entry| (entry.offset, entry.length, entry.keyframe)).collect()
    }

    #[cfg(test)]
    fn fragment_starts(&self) -> Vec<f64> {
        self.entries.iter().map(|entry| entry.start_seconds).collect()
    }
}

impl Drop for DiskRing {
    fn drop(&mut self) {
        let _ = self.cleanup();
    }
}

/// Picks the newest entries covering `wanted_seconds`. If the first selected entry is not a
/// keyframe, the preceding entry is included so a saved file always decodes from its first
/// frame. Shared by the in-memory and disk rings so their cutoffs cannot drift apart.
pub(crate) fn select_window<T>(
    entries: &VecDeque<T>,
    wanted_seconds: f64,
    duration: impl Fn(&T) -> f64,
    keyframe: impl Fn(&T) -> bool,
) -> Option<(usize, usize)> {
    if entries.is_empty() {
        return None;
    }
    let mut start = entries.len();
    let mut accumulated = 0.0;
    for (index, entry) in entries.iter().enumerate().rev() {
        start = index;
        accumulated += duration(entry);
        if accumulated >= wanted_seconds {
            break;
        }
    }
    if entries.get(start).is_some_and(|entry| !keyframe(entry)) && start > 0 {
        start -= 1;
    }
    Some((start, entries.len()))
}

/// Creates a unique ring path in `directory`. The prefix is swept at the next start.
pub(crate) fn new_path(directory: &Path) -> PathBuf {
    directory.join(format!("{REPLAY_FILE_PREFIX}{}-{}.fmp4", std::process::id(), nonce()))
}

/// Removes replay files left by a previous controller or capture crash. Only names carrying
/// the private prefix are touched; saved recordings and `.part` save snapshots are preserved.
pub(crate) fn sweep_stale(directory: &Path) -> Result<()> {
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(error).with_context(|| {
                format!("Could not inspect the capture inbox at {}", directory.display())
            });
        }
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.contains(REPLAY_FILE_PREFIX) && entry.file_type()?.is_file() {
            std::fs::remove_file(entry.path()).with_context(|| {
                format!("Could not remove the stale replay file {}", entry.path().display())
            })?;
        }
    }
    Ok(())
}

/// Free bytes on the volume that holds `directory`. Windows reports the real figure; other
/// platforms return `None` because the disk ring is only started by the WGC adapter.
#[cfg(windows)]
pub(crate) fn free_bytes(directory: &Path) -> Option<u64> {
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::core::HSTRING;
    let path = HSTRING::from(directory.as_os_str());
    let mut free = 0u64;
    unsafe { GetDiskFreeSpaceExW(&path, Some(&mut free), None, None) }.ok()?;
    Some(free)
}

#[cfg(not(windows))]
pub(crate) fn free_bytes(_directory: &Path) -> Option<u64> {
    None
}

fn preflight(path: &Path, max_bytes: usize, free_bytes: Option<u64>) -> Result<()> {
    let Some(free) = free_bytes else {
        return Ok(());
    };
    let required =
        u64::try_from(max_bytes).unwrap_or(u64::MAX).saturating_add(PREFLIGHT_HEADROOM_BYTES);
    if free < required {
        let directory = path.parent().unwrap_or_else(|| Path::new("."));
        bail!(
            "Disk replay needs about {} MB free in {}, but only {} MB is available. Free space \
             on that drive, choose RAM storage, or shorten the replay buffer.",
            megabytes(required),
            directory.display(),
            megabytes(free)
        );
    }
    Ok(())
}

fn megabytes(bytes: u64) -> u64 {
    const MIB: u64 = 1024 * 1024;
    bytes.saturating_add(MIB - 1) / MIB
}

fn advance(offset: u64, length: usize, capacity: usize) -> u64 {
    let capacity = capacity as u128;
    if capacity == 0 {
        return 0;
    }
    ((offset as u128 + length as u128) % capacity) as u64
}

fn nonce() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos()
}

fn write_circular(file: &File, offset: u64, capacity: usize, bytes: &[u8]) -> io::Result<()> {
    let first = ((capacity as u64 - offset).min(bytes.len() as u64)) as usize;
    write_at(file, offset, &bytes[..first])?;
    if first < bytes.len() {
        write_at(file, 0, &bytes[first..])?;
    }
    Ok(())
}

fn read_circular(file: &File, offset: u64, capacity: usize, output: &mut [u8]) -> io::Result<()> {
    let first = ((capacity as u64 - offset).min(output.len() as u64)) as usize;
    read_at(file, offset, &mut output[..first])?;
    if first < output.len() {
        read_at(file, 0, &mut output[first..])?;
    }
    Ok(())
}

#[cfg(windows)]
fn read_at(file: &File, offset: u64, output: &mut [u8]) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    let mut done = 0;
    while done < output.len() {
        match file.seek_read(&mut output[done..], offset + done as u64) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the disk replay file ended inside a fragment",
                ));
            }
            Ok(read) => done += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(windows)]
fn write_at(file: &File, offset: u64, bytes: &[u8]) -> io::Result<()> {
    use std::os::windows::fs::FileExt;
    let mut done = 0;
    while done < bytes.len() {
        match file.seek_write(&bytes[done..], offset + done as u64) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "the disk replay file accepted no bytes",
                ));
            }
            Ok(written) => done += written,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn read_at(file: &File, offset: u64, output: &mut [u8]) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    let mut done = 0;
    while done < output.len() {
        match file.read_at(&mut output[done..], offset + done as u64) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the disk replay file ended inside a fragment",
                ));
            }
            Ok(read) => done += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn write_at(file: &File, offset: u64, bytes: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    let mut done = 0;
    while done < bytes.len() {
        match file.write_at(&bytes[done..], offset + done as u64) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "the disk replay file accepted no bytes",
                ));
            }
            Ok(written) => done += written,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "laqtah-replay-{name}-{}-{}",
                std::process::id(),
                nonce()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn ring(dir: &TempDir, seconds: u32, max_bytes: usize) -> DiskRing {
        DiskRing::create(new_path(dir.path()), seconds, max_bytes, Some(u64::MAX)).unwrap()
    }

    #[test]
    fn evicts_old_entries_by_time() {
        let dir = TempDir::new("time");
        let mut ring = ring(&dir, 5, 1024 * 1024);
        ring.set_init(b"init").unwrap();
        for index in 0..9u8 {
            ring.push(&[index], f64::from(index), 1.0, true).unwrap();
        }
        assert!((ring.retained_seconds() - 5.0).abs() < 1e-9);
        assert_eq!(ring.fragment_count(), 5);
        assert_eq!(ring.fragment_starts(), vec![4.0, 5.0, 6.0, 7.0, 8.0]);
        let snapshot = ring.snapshot(None).unwrap().unwrap();
        assert_eq!(&snapshot[..4], b"init");
        assert_eq!(&snapshot[4..], &[4, 5, 6, 7, 8]);
    }

    #[test]
    fn evicts_old_entries_by_bytes_without_splitting_a_fragment() {
        let dir = TempDir::new("bytes");
        let mut ring = ring(&dir, 60, 100);
        ring.set_init(b"init").unwrap();
        ring.push(&[1; 60], 0.0, 1.0, true).unwrap();
        ring.push(&[2; 60], 1.0, 1.0, true).unwrap();
        assert_eq!(ring.fragment_count(), 1);
        assert_eq!(ring.retained_bytes(), 60);
        let snapshot = ring.snapshot(None).unwrap().unwrap();
        assert_eq!(&snapshot[4..], &[2; 60]);
    }

    #[test]
    fn snapshot_selection_is_keyframe_aware() {
        let dir = TempDir::new("keyframe");
        let mut ring = ring(&dir, 60, 1024);
        ring.set_init(b"init").unwrap();
        // A=key, B=key, C=non-key, D=non-key. A one-second request selects D, so C must be
        // pulled in; a two-second request selects C and D, so B must be pulled in.
        ring.push(b"AAAA", 0.0, 1.0, true).unwrap();
        ring.push(b"BBBB", 1.0, 1.0, true).unwrap();
        ring.push(b"CCCC", 2.0, 1.0, false).unwrap();
        ring.push(b"DDDD", 3.0, 1.0, false).unwrap();

        let one = ring.snapshot(Some(1)).unwrap().unwrap();
        assert_eq!(&one[4..], b"CCCCDDDD");
        let two = ring.snapshot(Some(2)).unwrap().unwrap();
        assert_eq!(&two[4..], b"BBBBCCCCDDDD");
    }

    #[test]
    fn wrapped_fragments_keep_their_offsets_and_bytes() {
        let dir = TempDir::new("wrap");
        let mut ring = ring(&dir, 60, 100);
        ring.set_init(b"init").unwrap();
        ring.push(&[0x10; 40], 0.0, 1.0, true).unwrap();
        ring.push(&[0x20; 40], 1.0, 1.0, true).unwrap();
        ring.push(&[0x30; 40], 2.0, 1.0, true).unwrap();

        // The first fragment is evicted for the byte cap, so the last two live. The third
        // starts at 80 and wraps through the start of the circular area.
        let ranges = ring.fragment_ranges();
        assert_eq!(ranges, vec![(40, 40, true), (80, 40, true)]);
        let snapshot = ring.snapshot(None).unwrap().unwrap();
        assert_eq!(&snapshot[..4], b"init");
        assert_eq!(&snapshot[4..44], &[0x20; 40]);
        assert_eq!(&snapshot[44..], &[0x30; 40]);
        assert!(snapshot.len() < ring.max_bytes + 4);
    }

    #[test]
    fn snapshot_streams_init_and_selected_fragments_to_a_file() {
        let dir = TempDir::new("write");
        let mut ring = ring(&dir, 60, 1024);
        ring.set_init(b"init").unwrap();
        ring.push(b"AAAA", 0.0, 1.0, true).unwrap();
        ring.push(b"BBBB", 1.0, 1.0, true).unwrap();
        ring.push(b"CCCC", 2.0, 1.0, true).unwrap();
        let output = dir.path().join("snapshot.part");
        let written = ring.write_snapshot(Some(2), &output).unwrap().unwrap();
        let bytes = std::fs::read(&output).unwrap();
        assert_eq!(written, bytes.len() as u64);
        assert_eq!(bytes, b"initBBBBCCCC");
        // The fMP4 save path expects a complete init segment first.
        assert!(bytes.starts_with(b"init"));
    }

    #[test]
    fn cleanup_removes_the_temp_file_and_is_idempotent() {
        let dir = TempDir::new("cleanup");
        let mut ring = ring(&dir, 10, 1024);
        let path = ring.path().to_path_buf();
        assert!(path.exists());
        ring.cleanup().unwrap();
        assert!(!path.exists());
        ring.cleanup().unwrap();
    }

    #[test]
    fn stale_sweep_only_removes_replay_temp_files() {
        let dir = TempDir::new("sweep");
        let stale = dir.path().join(".laqtah-replay-12-34.fmp4");
        let saved = dir.path().join("Laqtah-123.mp4");
        let partial = dir.path().join(".laqtah-123.fmp4.part");
        std::fs::write(&stale, b"x").unwrap();
        std::fs::write(&saved, b"x").unwrap();
        std::fs::write(&partial, b"x").unwrap();
        sweep_stale(dir.path()).unwrap();
        assert!(!stale.exists());
        assert!(saved.exists());
        assert!(partial.exists());
    }

    #[test]
    fn preflight_refuses_a_drive_without_room_and_leaves_no_file() {
        let dir = TempDir::new("preflight");
        let path = dir.path().join("replay.fmp4");
        let error = DiskRing::create(path.clone(), 10, 1024 * 1024, Some(1024)).unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("Disk replay needs about"), "{message}");
        assert!(message.contains("choose RAM storage"), "{message}");
        assert!(!path.exists());
    }

    #[test]
    fn a_fragment_larger_than_the_byte_cap_is_refused() {
        let dir = TempDir::new("oversize");
        let mut ring = ring(&dir, 10, 10);
        let error = ring.push(&[0; 11], 0.0, 1.0, true).unwrap_err();
        assert!(format!("{error:#}").contains("does not fit the"), "{error:#}");
        assert!(ring.is_empty());
    }

    #[test]
    fn write_failures_are_reported_instead_of_dropped() {
        let dir = TempDir::new("write-error");
        let mut ring = ring(&dir, 10, 1024);
        ring.cleanup().unwrap();
        let error = ring.push(b"AA", 0.0, 1.0, true).unwrap_err();
        assert!(format!("{error:#}").contains("closed"), "{error:#}");
    }

    #[test]
    fn partial_snapshots_are_removed_when_the_copy_fails() {
        let dir = TempDir::new("partial");
        let mut ring = ring(&dir, 60, 1024);
        ring.set_init(b"init").unwrap();
        ring.push(b"AAAA", 0.0, 1.0, true).unwrap();
        // Closing the ring makes the range copy fail after the snapshot file was created.
        let source = ring.file.take();
        let output = dir.path().join("partial.part");
        let error = ring.write_snapshot(None, &output).unwrap_err();
        assert!(format!("{error:#}").contains("closed"), "{error:#}");
        assert!(!output.exists());
        drop(source);
    }
}
