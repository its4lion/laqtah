//! The clip library: where recordings live, how they are named and how they are found again.
//!
//! Recordings are ordinary files in ordinary folders. A sidecar file next to each recording
//! holds the metadata the app needs. A recording without a sidecar is still a valid recording:
//! scanning rebuilds what it can and never deletes anything it did not create.

use anyhow::{Context, Result};
use laqtah_contract::{AudioTrack, CONTRACT_VERSION, ClipMetadata, ClipSummary};
use laqtah_storage::storage;
pub use laqtah_storage::storage::{new_clip_id, unix_millis, unix_seconds};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// The folder used when the game is not known.
pub const UNKNOWN_GAME: &str = "Desktop";

/// The video containers the library recognises.
pub const VIDEO_EXTENSIONS: [&str; 6] = ["mp4", "mkv", "mov", "webm", "avi", "m4v"];

/// A clip in the library of favorites.
const FAVORITES_FILE: &str = "favorites.json";

/// Reads the starred clip ids.
fn read_favorites() -> Vec<String> {
    storage::config_dir()
        .ok()
        .and_then(|dir| storage::read_json::<Vec<String>>(&dir.join(FAVORITES_FILE)).ok())
        .unwrap_or_default()
}

/// Writes the starred clip ids.
fn write_favorites(ids: &[String]) {
    if let Ok(dir) = storage::config_dir()
        && let Err(error) = storage::write_json(&dir.join(FAVORITES_FILE), &ids.to_vec())
    {
        eprintln!("The favorites were not saved: {error:#}");
    }
}

/// The clip library.
#[derive(Debug, Clone)]
pub struct Library {
    root: PathBuf,
}

impl Library {
    /// Creates a library rooted at a folder.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The default library root, the user's video folder.
    pub fn default_root() -> PathBuf {
        if let Some(path) = std::env::var_os("CLIP_LIBRARY") {
            return PathBuf::from(path);
        }
        if let Ok(path) = laqtah_storage::storage::config_dir()
            .and_then(|p| laqtah_storage::storage::read_json::<String>(&p.join("library.json")))
            && Path::new(&path).is_absolute()
        {
            return path.into();
        }
        let videos = std::env::var_os("XDG_VIDEOS_DIR")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Videos")))
            .unwrap_or_else(std::env::temp_dir);
        Self::root_in(videos)
    }

    /// Picks the new folder unless only the pre-rename library exists.
    fn root_in(videos: PathBuf) -> PathBuf {
        let laqtah = videos.join("Laqtah");
        let legacy = videos.join("Clip");
        if legacy.is_dir() && !laqtah.exists() { legacy } else { laqtah }
    }

    /// The root folder of the library.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Creates the library folder if it does not exist yet.
    pub fn ensure_root(&self) -> Result<()> {
        std::fs::create_dir_all(&self.root)
            .with_context(|| format!("failed to create {}", self.root.display()))
    }

    /// The folder a clip of a game belongs in.
    pub fn folder_for(&self, game: Option<&str>) -> PathBuf {
        match game {
            Some(game) if !game.trim().is_empty() => self.root.join(sanitize_folder(game)),
            _ => self.root.join(UNKNOWN_GAME),
        }
    }

    /// Moves a finished recording into the library and writes its metadata.
    pub fn adopt(
        &self,
        recorded: &Path,
        game: Option<&str>,
        metadata: ClipMetadata,
    ) -> Result<ClipSummary> {
        self.ensure_root()?;
        let folder = self.folder_for(game);
        std::fs::create_dir_all(&folder)
            .with_context(|| format!("failed to create {}", folder.display()))?;

        let extension = recorded.extension().and_then(|value| value.to_str()).unwrap_or("mp4");
        let file_name = format!("{}.{extension}", metadata.clip_id);
        let destination = folder.join(&file_name);

        if destination.exists() {
            // Never overwrite: the clip id is unique, so this only happens on a real collision.
            anyhow::bail!("a file with that name already exists: {}", destination.display());
        }
        // Capture Inbox is on the same filesystem. Hard-link is atomic and cannot replace
        // a raced destination; the engine output remains recoverable on every failure.
        std::fs::hard_link(recorded, &destination)?;
        if let Err(error) = self.write_metadata(&destination, &metadata) {
            eprintln!(
                "Recording preserved at {}; metadata failed: {error:#}",
                destination.display()
            );
        } else {
            std::fs::remove_file(recorded)?;
        }

        Ok(summary_from(&metadata, &destination, read_favorites().contains(&metadata.clip_id)))
    }

    /// The sidecar path of a recording.
    pub fn metadata_path(video: &Path) -> PathBuf {
        let mut name = video.file_name().unwrap_or_default().to_os_string();
        name.push(".clip.json");
        video.with_file_name(name)
    }

    /// Writes the sidecar of a recording.
    pub fn write_metadata(&self, video: &Path, metadata: &ClipMetadata) -> Result<()> {
        let path = Self::metadata_path(video);
        let json = serde_json::to_string_pretty(metadata)?;
        let _ = json;
        laqtah_storage::storage::write_json(&path, metadata)
    }

    /// Reads the sidecar of a recording.
    pub fn read_metadata(video: &Path) -> Option<ClipMetadata> {
        let path = Self::metadata_path(video);
        let contents = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&contents).ok()
    }

    /// Updates a display name without moving the video or changing its capture metadata.
    pub fn rename(&self, clip_id: &str, title: &str) -> Result<Option<String>> {
        let title = title.trim();
        anyhow::ensure!(
            title.chars().count() <= 120 && !title.chars().any(char::is_control),
            "Enter a clip name of up to 120 characters on one line"
        );
        let video = self.find(clip_id)?;
        let title = (!title.is_empty()).then(|| title.to_owned());
        laqtah_storage::storage::write_json(&title_path(&video), &title)?;
        Ok(title)
    }

    /// Lists the clips in the library.
    ///
    /// Recordings without a sidecar are recovered by probing them, so a folder that was moved
    /// into the library by hand still shows up.
    pub fn scan(&self) -> Result<Vec<ClipSummary>> {
        let mut clips = Vec::new();
        if !self.root.exists() {
            return Ok(clips);
        }
        let favorites = read_favorites();
        for entry in walk(&self.root) {
            // Exports are not recordings, they are the result of editing one.
            if entry
                .parent()
                .and_then(|parent| parent.file_name())
                .and_then(|name| name.to_str())
                .is_some_and(|name| name == "Exports" || name == "Capture Inbox")
            {
                continue;
            }
            let Some(extension) = entry.extension().and_then(|value| value.to_str()) else {
                continue;
            };
            if !VIDEO_EXTENSIONS.iter().any(|known| known.eq_ignore_ascii_case(extension)) {
                continue;
            }
            clips.push(self.describe_in(&entry, &favorites));
        }
        clips.sort_by_key(|clip| std::cmp::Reverse(clip.created_at_unix));
        Ok(clips)
    }

    /// Describes one recording, rebuilding the metadata when it is missing.
    pub fn describe(&self, video: &Path) -> ClipSummary {
        self.describe_in(video, &read_favorites())
    }

    /// Describes one recording against a known set of favorites, so a scan shares the
    /// single favorites read.
    fn describe_in(&self, video: &Path, favorites: &[String]) -> ClipSummary {
        if let Some(metadata) = Self::read_metadata(video) {
            let id = metadata.clip_id.clone();
            return summary_from(&metadata, video, favorites.contains(&id));
        }

        // No sidecar: recover what can be recovered from the file itself.
        let file = std::fs::metadata(video).ok();
        let created_at_unix = file
            .as_ref()
            .and_then(|metadata| metadata.modified().ok())
            .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        let summary =
            crate::editor::probe_summary(video).unwrap_or(laqtah_contract::ProbeSummary {
                duration_seconds: 0.0,
                width: 0,
                height: 0,
                fps: 0.0,
                audio_labels: Vec::new(),
            });
        let clip_id = clip_id_for(video);

        ClipSummary {
            favorite: favorites.contains(&clip_id),
            clip_id,
            path: video.display().to_string(),
            title: read_title(video),
            size_bytes: file.map(|metadata| metadata.len()),
            created_at_unix,
            duration_seconds: summary.duration_seconds,
            width: summary.width,
            height: summary.height,
            fps: summary.fps as u32,
            audio_labels: summary.audio_labels,
            game: game_from_path(video, &self.root),
        }
    }

    /// Deletes a clip and its sidecar.
    ///
    /// This is an explicit action of the user. Only files inside the library are removed, and
    /// the clip is resolved through its id, so a path from the interface never reaches the
    /// filesystem unchecked.
    pub fn delete(&self, clip_id: &str) -> Result<PathBuf> {
        let path = self.find(clip_id)?;
        remove_recording(&path);
        // A deleted clip cannot be a favorite any more.
        let mut ids = read_favorites();
        let before = ids.len();
        ids.retain(|id| id != clip_id);
        if ids.len() != before {
            write_favorites(&ids);
        }
        Ok(path)
    }

    /// Deletes the oldest, unstarred clips while the library is over a byte budget.
    ///
    /// Automatic cleanup only runs after a save: an interactive request never waits on it,
    /// and favorites are never touched. The summary must be from a fresh scan.
    pub fn trim_to(&self, keep_bytes: u64, within: &[ClipSummary]) -> Result<Vec<String>> {
        if keep_bytes == 0 {
            // Zero disables the policy: the user decides what to delete.
            return Ok(Vec::new());
        }
        let favorites = read_favorites();
        let mut used = self.disk_usage();
        if used <= keep_bytes {
            return Ok(Vec::new());
        }
        let mut removed = Vec::new();
        // The list arrives newest first; the oldest clip is at the end.
        for clip in within.iter().rev() {
            if used <= keep_bytes {
                break;
            }
            if favorites.contains(&clip.clip_id) {
                continue;
            }
            let Ok(path) = laqtah_storage::storage::contained(&self.root, Path::new(&clip.path))
            else {
                continue;
            };
            used =
                used.saturating_sub(std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0));
            remove_recording(&path);
            removed.push(clip.clip_id.clone());
            let mut ids = read_favorites();
            ids.retain(|id| id != &clip.clip_id);
            write_favorites(&ids);
        }
        Ok(removed)
    }

    /// The bytes of everything in the library, symlinks excluded.
    pub fn disk_usage(&self) -> u64 {
        walk(&self.root)
            .iter()
            .filter_map(|path| std::fs::metadata(path).ok().map(|metadata| metadata.len()))
            .sum()
    }

    /// Stars or unstars a clip. Starring is confirmed against the real clip id.
    pub fn set_favorite(&self, clip_id: &str, favorite: bool) -> Result<bool> {
        self.find(clip_id)?;
        let mut ids = read_favorites();
        let starred = ids.contains(&clip_id.to_string());
        if favorite && !starred {
            ids.push(clip_id.to_string());
            write_favorites(&ids);
        }
        if !favorite && starred {
            ids.retain(|id| id != clip_id);
            write_favorites(&ids);
        }
        Ok(favorite)
    }

    /// Finds the file of a clip by its id.
    pub fn find(&self, clip_id: &str) -> Result<PathBuf> {
        self.scan()?
            .into_iter()
            .find(|clip| clip.clip_id == clip_id)
            .map(|clip| PathBuf::from(clip.path))
            .with_context(|| format!("no clip with the id {clip_id}"))
            .and_then(|path| laqtah_storage::storage::contained(&self.root, &path))
    }
}

/// Removes a recording and its sidecar without resolving the path again.
fn remove_recording(path: &Path) {
    if let Err(error) = std::fs::remove_file(path) {
        eprintln!("{} could not be removed: {error:#}", path.display());
    }
    for sidecar in [Library::metadata_path(path), title_path(path)] {
        if sidecar.exists() {
            let _ = std::fs::remove_file(sidecar);
        }
    }
}

fn title_path(video: &Path) -> PathBuf {
    let mut name = video.file_name().unwrap_or_default().to_os_string();
    name.push(".title.json");
    video.with_file_name(name)
}

fn read_title(video: &Path) -> Option<String> {
    laqtah_storage::storage::read_json(&title_path(video)).ok().flatten()
}

/// The FNV hash of a clip id, reused wherever a cache file is named after a clip.
pub fn id_hash(clip_id: &str) -> u64 {
    clip_id.bytes().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    })
}

/// The editable cover stills of a clip, in creation order. Each pick makes a new file so
/// caches cannot serve an older picture once the cover changes.
pub fn covers_of(video: &Path, clip_id: &str) -> Vec<PathBuf> {
    let Some(folder) = video.parent() else { return Vec::new() };
    let prefix = format!("cover-{:x}-", id_hash(clip_id));
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut covers: Vec<(u64, PathBuf)> = entries
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(&prefix) && name.ends_with(".png"))
        })
        .filter_map(|entry| {
            let stamp = entry
                .file_name()
                .to_str()?
                .trim_start_matches(&prefix)
                .trim_end_matches(".png")
                .to_string();
            let stamp = u64::from_str_radix(&stamp, 16).ok()?;
            Some((stamp, entry.path()))
        })
        .collect();
    covers.sort_by_key(|(stamp, _)| *stamp);
    covers.into_iter().map(|(_, path)| path).collect()
}

/// The name of a brand new cover file for a clip.
pub fn next_cover_path(video: &Path, clip_id: &str) -> PathBuf {
    let folder = video.parent().map(Path::to_path_buf).unwrap_or_else(|| video.to_path_buf());
    folder.join(format!("cover-{:x}-{:x}.png", id_hash(clip_id), unix_millis()))
}

/// The free bytes of the filesystem that holds a folder, when the system tells.
pub fn free_bytes(root: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        let text = root.display().to_string();
        let call = std::ffi::CString::new(text).ok();
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        let call = call.as_ref()?;
        if unsafe { libc::statvfs(call.as_ptr(), &mut stat) } == 0 {
            Some(stat.f_bavail * stat.f_frsize)
        } else {
            None
        }
    }
    #[cfg(windows)]
    {
        let path = windows::core::HSTRING::from(root);
        let mut free = 0u64;
        unsafe {
            windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
                &path,
                Some(&mut free),
                None,
                None,
            )
        }
        .ok()
        .map(|()| free)
    }
}

/// Builds the summary of a clip from its metadata.
fn summary_from(metadata: &ClipMetadata, path: &Path, favorite: bool) -> ClipSummary {
    ClipSummary {
        clip_id: metadata.clip_id.clone(),
        path: path.display().to_string(),
        title: read_title(path),
        size_bytes: std::fs::metadata(path).ok().map(|file| file.len()),
        created_at_unix: metadata.created_at_unix,
        duration_seconds: metadata.duration_seconds,
        width: metadata.width,
        height: metadata.height,
        fps: metadata.fps,
        audio_labels: metadata
            .audio_tracks
            .iter()
            .filter(|track| !track.is_combined)
            .map(|track| track.label.clone())
            .collect(),
        game: metadata.game.clone(),
        favorite,
    }
}

/// The game a clip belongs to, derived from its folder.
fn game_from_path(video: &Path, root: &Path) -> Option<String> {
    let folder = video.parent()?;
    let name = folder.file_name()?.to_str()?.to_string();
    if name == UNKNOWN_GAME {
        return None;
    }
    if folder.starts_with(root) { Some(name) } else { None }
}

/// A stable id for a clip that has no metadata.
///
/// The id has to survive a rescan, so it is derived from the name and the path of the file
/// and never from the current time.
fn clip_id_for(video: &Path) -> String {
    let name = video.file_stem().and_then(|value| value.to_str()).unwrap_or("clip");
    let path = video.display().to_string();
    format!("{name}-{:08x}", stable_hash(&path))
}

/// A small hash that is stable across runs.
fn stable_hash(value: &str) -> u32 {
    // The hash is only used to tell files with the same name apart, it does not have to be
    // cryptographic.
    let mut hash: u32 = 2166136261;
    for byte in value.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(16777619);
    }
    hash
}

/// Builds the metadata of a saved recording.
pub fn metadata_for(
    clip_id: &str,
    info: &laqtah_contract::MediaInfo,
    sources: &[(String, String)],
    game: Option<&str>,
) -> ClipMetadata {
    metadata_with_mix(clip_id, info, sources, game, false)
}

/// Maps a backend-declared first compatibility mix without guessing from track names.
pub fn metadata_with_mix(
    clip_id: &str,
    info: &laqtah_contract::MediaInfo,
    sources: &[(String, String)],
    game: Option<&str>,
    mix_first: bool,
) -> ClipMetadata {
    let videos = info.video_streams();
    let video = videos.first();
    let audio_tracks: Vec<AudioTrack> = info
        .audio_streams()
        .iter()
        .enumerate()
        .map(|(position, stream)| {
            let label = stream.title.clone().unwrap_or_else(|| "Audio".to_string());
            // The engine names a track after the device, with a prefix. The source id is the
            // stable identity, so it is looked up instead of guessed from the label.
            let is_combined = mix_first && position == 0;
            let source_id = position
                .checked_sub(usize::from(mix_first))
                .and_then(|position| sources.get(position))
                .map(|(id, _)| id.clone());
            AudioTrack {
                stream_index: stream.index,
                source_id,
                label: if is_combined { "Compatibility mix".into() } else { label },
                codec: stream.codec_name.clone(),
                channels: stream.channels.unwrap_or(2),
                sample_rate: stream.sample_rate.unwrap_or(48_000),
                is_combined,
            }
        })
        .collect();

    ClipMetadata {
        clip_id: clip_id.to_string(),
        contract_version: CONTRACT_VERSION,
        created_at_unix: unix_seconds(),
        duration_seconds: info.duration_seconds,
        width: video.and_then(|stream| stream.width).unwrap_or(0),
        height: video.and_then(|stream| stream.height).unwrap_or(0),
        fps: video
            .and_then(|stream| stream.avg_frame_rate.clone())
            .and_then(|rate| {
                let (numerator, denominator) = rate.split_once('/')?;
                let numerator: f64 = numerator.parse().ok()?;
                let denominator: f64 = denominator.parse().ok()?;
                Some(numerator / denominator)
            })
            .unwrap_or(0.0) as u32,
        video_stream_index: video.map(|stream| stream.index).unwrap_or(0),
        audio_tracks,
        game: game.map(ToString::to_string),
    }
}

/// Turns a game name into a folder name that is safe on every filesystem.
pub fn sanitize_folder(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|character| match character {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            character if character.is_control() => ' ',
            character => character,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.').trim();
    if trimmed.is_empty() { UNKNOWN_GAME.to_string() } else { trimmed.to_string() }
}

/// Walks a folder tree.
fn walk(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return files;
    };
    for entry in entries.flatten() {
        if entry.file_type().map(|t| t.is_symlink()).unwrap_or(true) {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            files.extend(walk(&path));
        } else {
            files.push(path);
        }
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_new_video_folder_wins_unless_only_the_legacy_one_exists() {
        let root = std::env::temp_dir().join(format!("laqtah-root-{}", new_clip_id()));
        std::fs::create_dir_all(&root).expect("create the test folder");

        assert_eq!(Library::root_in(root.clone()), root.join("Laqtah"));
        std::fs::create_dir(root.join("Clip")).expect("create the legacy library");
        assert_eq!(
            Library::root_in(root.clone()),
            root.join("Clip"),
            "an existing install keeps finding its recordings"
        );
        std::fs::create_dir(root.join("Laqtah")).expect("create the new library");
        assert_eq!(
            Library::root_in(root.clone()),
            root.join("Laqtah"),
            "once both exist the new folder is authoritative"
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn clip_id_is_stable_for_the_same_file() {
        let path = Path::new("/tmp/clip/Unknown Game/clip-abc-edit.mp4");
        let first = clip_id_for(path);
        let second = clip_id_for(path);
        assert_eq!(first, second, "the id of a file must not change between scans");
        assert!(!first.ends_with(&unix_millis().to_string()));
    }

    #[test]
    fn different_files_get_different_ids() {
        let one = clip_id_for(Path::new("/tmp/clip/a.mp4"));
        let other = clip_id_for(Path::new("/tmp/clip/b.mp4"));
        assert_ne!(one, other);
    }

    #[test]
    fn clip_display_name_survives_a_scan_without_changing_the_video() {
        let root = std::env::temp_dir().join(format!("laqtah-rename-{}", new_clip_id()));
        let library = Library::new(root.clone());
        library.ensure_root().expect("create the test library");
        let video = root.join("original.mp4");
        std::fs::write(&video, b"original").expect("write the test recording");
        library
            .write_metadata(
                &video,
                &ClipMetadata {
                    clip_id: "clip-original".into(),
                    contract_version: CONTRACT_VERSION,
                    created_at_unix: 1,
                    duration_seconds: 1.0,
                    width: 640,
                    height: 360,
                    fps: 30,
                    video_stream_index: 0,
                    audio_tracks: Vec::new(),
                    game: Some("Test game".into()),
                },
            )
            .expect("write the capture metadata");

        library.rename("clip-original", "  New name  ").expect("rename");
        let clip = library.scan().expect("scan").remove(0);
        assert_eq!(clip.title.as_deref(), Some("New name"));
        assert_eq!(clip.game.as_deref(), Some("Test game"));
        assert_eq!(std::fs::read(&video).expect("read original"), b"original");
        library.rename("clip-original", "").expect("reset name");
        assert!(library.describe(&video).title.is_none());
        std::fs::remove_dir_all(root).expect("remove the test library");
    }

    #[test]
    fn automatic_cleanup_spares_favorites_and_obeys_the_budget() {
        let root = std::env::temp_dir().join(format!("clip-trim-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let config = root.join("config");
        std::fs::create_dir_all(&config).expect("create the own config of the test");
        // The unit tests run one at a time, so the config env change is safe here.
        unsafe {
            std::env::set_var("CLIP_CONFIG_DIR", &config);
        }
        let library = Library::new(root.join("lib"));
        library.ensure_root().expect("create the library");

        let metadata = |id: &str, created: u64| ClipMetadata {
            clip_id: id.to_string(),
            contract_version: CONTRACT_VERSION,
            created_at_unix: created,
            duration_seconds: 1.0,
            width: 640,
            height: 360,
            fps: 30,
            video_stream_index: 0,
            audio_tracks: Vec::new(),
            game: None,
        };
        // clip-old: the clip that has to go; clip-starred is protected; clip-new survives.
        for (id, created, fill) in
            [("clip-old", 1_000u64, 20u64), ("clip-starred", 2_000, 100), ("clip-new", 3_000, 100)]
        {
            let video = root.join("lib").join(format!("{id}.mp4"));
            std::fs::write(&video, vec![0u8; fill as usize]).expect("write the fake recording");
            library.write_metadata(&video, &metadata(id, created)).expect("write the sidecar");
        }
        library.set_favorite("clip-starred", true).expect("star the middle clip");

        let clips = library.scan().expect("scan");
        assert_eq!(clips.len(), 3);
        let starred = clips.iter().find(|clip| clip.clip_id == "clip-starred").expect("there");
        assert!(starred.favorite, "the scan knows the star");
        assert_eq!(starred.size_bytes, Some(100));

        // 220 bytes on disk; with a 110 byte budget the two non-favorites have to go.
        let removed = library.trim_to(110, &clips).expect("trim");
        assert!(removed.iter().any(|id| id == "clip-old"), "the oldest clip is trimmed");
        assert_eq!(library.scan().expect("after the trim").len(), 1);

        let still_there = library.scan().expect("scan again").pop().expect("one is left");
        assert_eq!(still_there.clip_id, "clip-starred");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn covers_are_found_and_named_by_the_clip() {
        let root = std::env::temp_dir().join(format!("clip-cover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let video = root.join("lib").join("Gaming").join("clip-x.mp4");
        std::fs::create_dir_all(video.parent().expect("parent")).expect("create the game folder");
        let prefix = format!("cover-{:x}-", id_hash("clip-x"));
        std::fs::write(video.parent().unwrap().join(format!("{prefix}20.png")), b"one")
            .expect("write the older cover");
        std::fs::write(video.parent().unwrap().join(format!("{prefix}21.png")), b"two")
            .expect("write the newer cover");
        // A cover of a different clip must never be confused with this one.
        let other = format!("cover-{:x}-30.png", id_hash("clip-y"));
        std::fs::write(video.parent().unwrap().join(other), b"other").expect("write the other");

        let covers = covers_of(&video, "clip-x");
        assert_eq!(covers.len(), 2, "only the covers of this clip are found");
        assert!(covers[0].display().to_string().ends_with("-20.png"));
        assert!(covers[1].display().to_string().ends_with("-21.png"));
        let next = next_cover_path(&video, "clip-x");
        assert!(
            next.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(&prefix))
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
