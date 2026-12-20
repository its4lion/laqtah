//! The clip library: where recordings live, how they are named and how they are found again.
//!
//! Recordings are ordinary files in ordinary folders. One hidden `.laqtah/catalog.json` inside
//! the library root keeps their metadata. Videos without a catalog entry are still valid
//! recordings: scanning rebuilds what it can and never deletes anything it did not create.

pub use crate::catalog::catalog_root_for;
use crate::catalog::{self, Catalog, ClipRecord};
use anyhow::{Context, Result, bail};
use laqtah_contract::{AudioTrack, CONTRACT_VERSION, ClipMetadata, ClipSummary, ProbeSummary};
use laqtah_storage::storage;
pub use laqtah_storage::storage::{new_clip_id, unix_millis, unix_seconds};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// The folder used when the game is not known.
pub const UNKNOWN_GAME: &str = "Desktop";

/// The video containers the library recognises.
pub const VIDEO_EXTENSIONS: [&str; 6] = ["mp4", "mkv", "mov", "webm", "avi", "m4v"];

/// Legacy per-video metadata sidecar suffixes from older Laqtah builds.
const LEGACY_METADATA_SUFFIX: &str = ".clip.json";
const LEGACY_TITLE_SUFFIX: &str = ".title.json";
/// Legacy favorites list in the app config folder.
const LEGACY_FAVORITES_FILE: &str = "favorites.json";

fn legacy_metadata_path(video: &Path) -> PathBuf {
    let mut name = video.file_name().unwrap_or_default().to_os_string();
    name.push(LEGACY_METADATA_SUFFIX);
    video.with_file_name(name)
}

fn legacy_title_path(video: &Path) -> PathBuf {
    let mut name = video.file_name().unwrap_or_default().to_os_string();
    name.push(LEGACY_TITLE_SUFFIX);
    video.with_file_name(name)
}

fn read_legacy_metadata(video: &Path) -> Option<ClipMetadata> {
    let path = legacy_metadata_path(video);
    let contents = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&contents).ok()
}

fn read_legacy_favorites() -> Vec<String> {
    storage::config_dir()
        .ok()
        .and_then(|dir| storage::read_json::<Vec<String>>(&dir.join(LEGACY_FAVORITES_FILE)).ok())
        .unwrap_or_default()
}

fn remove_legacy_favorites() {
    if let Ok(dir) = storage::config_dir() {
        let path = dir.join(LEGACY_FAVORITES_FILE);
        if path.exists() {
            let _ = std::fs::remove_file(path);
        }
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

    /// Moves a finished recording into the library and writes its catalog entry.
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
        let destination = recording_destination(&folder, extension);

        if destination.exists() {
            // Never overwrite even if another save races between the check and the hard link.
            bail!("a file with that name already exists: {}", destination.display());
        }
        // Capture Inbox is on the same filesystem. Hard-link is atomic and cannot replace
        // a raced destination; the engine output remains recoverable on every failure.
        std::fs::hard_link(recorded, &destination)?;
        let mut catalog = Catalog::load(&self.root)?;
        let record = new_record(&self.root, &destination, metadata, false)?;
        catalog.clips.insert(record.metadata.clip_id.clone(), record.clone());
        if let Err(error) = catalog.save(&self.root) {
            eprintln!(
                "Recording preserved at {}; catalog failed: {error:#}",
                destination.display()
            );
        } else {
            std::fs::remove_file(recorded)?;
        }

        Ok(summary_from(&record, &destination))
    }

    /// Adds or updates a catalog entry for a recording, used by tests and media helpers.
    pub fn write_metadata(&self, video: &Path, metadata: &ClipMetadata) -> Result<()> {
        let mut catalog = Catalog::load(&self.root)?;
        let favorite = catalog.clips.get(&metadata.clip_id).is_some_and(|record| record.favorite);
        let record = new_record(&self.root, video, metadata.clone(), favorite)?;
        catalog.clips.insert(record.metadata.clip_id.clone(), record);
        catalog.save(&self.root)
    }

    /// Reads the metadata of a recording from the catalog that owns it.
    ///
    /// Legacy sidecars are still read during migration, but never written again.
    pub fn read_metadata(video: &Path) -> Option<ClipMetadata> {
        catalog::metadata_in_catalog(video).or_else(|| read_legacy_metadata(video))
    }

    /// Lists the live clips in the library.
    ///
    /// Every scan reconciles the hidden catalog with the files on disk: legacy sidecars are
    /// imported, missing clips are relinked by file identity or content fingerprint, and new
    /// recordings are adopted automatically.
    pub fn scan(&self) -> Result<Vec<ClipSummary>> {
        if !self.root.exists() {
            return Ok(Vec::new());
        }
        let mut catalog = Catalog::load(&self.root)?;
        let catalog_existed = Catalog::path(&self.root).is_file();
        let mut changed = !catalog_existed;
        let legacy_favorites = read_legacy_favorites();
        let has_legacy_favorites = storage::config_dir()
            .map(|dir| dir.join(LEGACY_FAVORITES_FILE).is_file())
            .unwrap_or(false);
        let files = media_files(&self.root);
        let mut cleanup_clip_sidecars: BTreeSet<PathBuf> = BTreeSet::new();
        let mut cleanup_title_sidecars: BTreeSet<PathBuf> = BTreeSet::new();
        let mut path_to_id: BTreeMap<String, String> =
            catalog.clips.iter().map(|(id, record)| (record.path.clone(), id.clone())).collect();

        // 1. Import valid legacy sidecars for videos that have no catalog entry yet, and make
        //    sure a tracked video with leftover sidecars gets cleaned up after the scan.
        for video in &files {
            let Some(relative) = catalog::relative_path(&self.root, video) else {
                continue;
            };
            if let Some(id) = path_to_id.get(&relative).cloned() {
                if let Some(record) = catalog.clips.get_mut(&id)
                    && !record.favorite
                    && legacy_favorites.contains(&id)
                {
                    record.favorite = true;
                    changed = true;
                }
                if legacy_metadata_path(video).exists() {
                    cleanup_clip_sidecars.insert(video.clone());
                }
                if legacy_title_path(video).exists() {
                    cleanup_title_sidecars.insert(video.clone());
                }
                continue;
            }
            if let Some(mut metadata) = read_legacy_metadata(video) {
                if catalog.clips.contains_key(&metadata.clip_id) {
                    metadata.clip_id = new_clip_id();
                }
                let favorite = legacy_favorites.contains(&metadata.clip_id);
                let record = new_record(&self.root, video, metadata, favorite)?;
                if catalog.clips.contains_key(&record.metadata.clip_id) {
                    continue;
                }
                path_to_id.insert(relative, record.metadata.clip_id.clone());
                catalog.clips.insert(record.metadata.clip_id.clone(), record);
                cleanup_clip_sidecars.insert(video.clone());
                cleanup_title_sidecars.insert(video.clone());
                changed = true;
            }
        }

        // 2. Match catalog paths to disk. Paths that still exist are refreshed in place.
        let mut claimed: BTreeSet<PathBuf> = BTreeSet::new();
        let mut missing: Vec<String> = Vec::new();
        for (id, record) in &mut catalog.clips {
            let resolved = catalog::resolve_path(&self.root, &record.path);
            if let Some(path) = resolved
                && path.is_file()
                && claimed.insert(path.clone())
            {
                if refresh_record(&path, record) {
                    changed = true;
                }
            } else {
                missing.push(id.clone());
            }
        }
        let mut untracked: Vec<PathBuf> =
            files.iter().filter(|video| !claimed.contains(*video)).cloned().collect();

        // 3. Relink missing entries by OS file identity (same-drive renames and folder renames).
        if !missing.is_empty() && !untracked.is_empty() {
            let mut by_id: BTreeMap<String, Vec<usize>> = BTreeMap::new();
            for (index, video) in untracked.iter().enumerate() {
                if let Some(id) = catalog::file_id_of(video) {
                    by_id.entry(id).or_default().push(index);
                }
            }
            let mut missing_by_id: BTreeMap<String, usize> = BTreeMap::new();
            for id in &missing {
                if let Some(file_id) =
                    catalog.clips.get(id).and_then(|record| record.file_id.as_ref())
                {
                    *missing_by_id.entry(file_id.clone()).or_default() += 1;
                }
            }
            let mut matched_entries = Vec::new();
            let mut matched_candidates = BTreeSet::new();
            for entry_id in &missing {
                let Some(record) = catalog.clips.get(entry_id) else {
                    continue;
                };
                let Some(file_id) = record.file_id.as_ref() else {
                    continue;
                };
                if missing_by_id.get(file_id) != Some(&1) {
                    continue;
                }
                let Some(indices) = by_id.get(file_id) else {
                    continue;
                };
                if indices.len() != 1 || matched_candidates.contains(&indices[0]) {
                    continue;
                }
                let candidate = untracked[indices[0]].clone();
                matched_candidates.insert(indices[0]);
                matched_entries.push((entry_id.clone(), candidate));
            }
            let mut relinked_ids = BTreeSet::new();
            let mut relinked_paths = BTreeSet::new();
            for (entry_id, candidate) in matched_entries {
                let Some(relative) = catalog::relative_path(&self.root, &candidate) else {
                    continue;
                };
                if let Some(record) = catalog.clips.get_mut(&entry_id) {
                    record.path = relative;
                    refresh_record(&candidate, record);
                    relinked_ids.insert(entry_id);
                    relinked_paths.insert(candidate.clone());
                    claimed.insert(candidate);
                    changed = true;
                }
            }
            missing.retain(|id| !relinked_ids.contains(id));
            untracked.retain(|video| !relinked_paths.contains(video));
        }

        // 4. Relink the rest by sampled content fingerprint (new drive, restore, move across
        //    volumes). Only a unique one-to-one match is accepted.
        if !missing.is_empty() && !untracked.is_empty() {
            let mut by_fingerprint: BTreeMap<(u64, String), Vec<PathBuf>> = BTreeMap::new();
            for video in &untracked {
                if let Some(fingerprint) = catalog::fingerprint(video) {
                    by_fingerprint
                        .entry((fingerprint.bytes, fingerprint.sample_hash))
                        .or_default()
                        .push(video.clone());
                }
            }
            let mut missing_by_fingerprint: BTreeMap<(u64, String), usize> = BTreeMap::new();
            for id in &missing {
                if let Some(fingerprint) =
                    catalog.clips.get(id).and_then(|record| record.fingerprint.as_ref())
                {
                    *missing_by_fingerprint
                        .entry((fingerprint.bytes, fingerprint.sample_hash.clone()))
                        .or_default() += 1;
                }
            }
            let mut matched_entries = Vec::new();
            let mut matched_candidates = BTreeSet::new();
            for entry_id in &missing {
                let Some(record) = catalog.clips.get(entry_id) else {
                    continue;
                };
                let Some(fingerprint) = record.fingerprint.as_ref() else {
                    continue;
                };
                let key = (fingerprint.bytes, fingerprint.sample_hash.clone());
                if missing_by_fingerprint.get(&key) != Some(&1) {
                    continue;
                }
                let Some(candidates) = by_fingerprint.get(&key) else {
                    continue;
                };
                if candidates.len() != 1 || matched_candidates.contains(&candidates[0]) {
                    continue;
                }
                let candidate = candidates[0].clone();
                matched_candidates.insert(candidate.clone());
                matched_entries.push((entry_id.clone(), candidate));
            }
            let mut relinked_ids = BTreeSet::new();
            let mut relinked_paths = BTreeSet::new();
            for (entry_id, candidate) in matched_entries {
                let Some(relative) = catalog::relative_path(&self.root, &candidate) else {
                    continue;
                };
                if let Some(record) = catalog.clips.get_mut(&entry_id) {
                    record.path = relative;
                    refresh_record(&candidate, record);
                    relinked_ids.insert(entry_id);
                    relinked_paths.insert(candidate.clone());
                    claimed.insert(candidate);
                    changed = true;
                }
            }
            missing.retain(|id| !relinked_ids.contains(id));
            untracked.retain(|video| !relinked_paths.contains(video));
        }

        // 5. Anything still untracked is a new clip. A copy of an existing clip gets a new
        //    clip id because its fingerprint only matches entries that are still present.
        for video in untracked {
            let Some(relative) = catalog::relative_path(&self.root, &video) else {
                continue;
            };
            if catalog.clips.values().any(|record| record.path == relative) {
                continue;
            }
            let mut metadata = fallback_metadata(&self.root, &video);
            let base_id = metadata.clip_id.clone();
            let favorite = legacy_favorites.contains(&base_id);
            if catalog.clips.contains_key(&metadata.clip_id) {
                metadata.clip_id = new_clip_id();
            }
            let record = new_record(&self.root, &video, metadata, favorite)?;
            catalog.clips.insert(record.metadata.clip_id.clone(), record);
            if legacy_title_path(&video).exists() {
                cleanup_title_sidecars.insert(video);
            }
            changed = true;
        }

        // 6. Persist once; only remove legacy sidecars after the catalog is safely on disk.
        if changed {
            catalog.save(&self.root)?;
        }
        if changed || catalog_existed {
            for video in cleanup_clip_sidecars {
                let sidecar = legacy_metadata_path(&video);
                if sidecar.exists() {
                    let _ = std::fs::remove_file(sidecar);
                }
            }
            for video in cleanup_title_sidecars {
                let sidecar = legacy_title_path(&video);
                if sidecar.exists() {
                    let _ = std::fs::remove_file(sidecar);
                }
            }
            if has_legacy_favorites {
                remove_legacy_favorites();
            }
        }

        let mut clips: Vec<ClipSummary> = catalog
            .clips
            .values()
            .filter_map(|record| {
                let path = catalog::resolve_path(&self.root, &record.path)?;
                path.is_file().then(|| summary_from(record, &path))
            })
            .collect();
        clips.sort_by_key(|clip| std::cmp::Reverse(clip.created_at_unix));
        Ok(clips)
    }

    /// Describes one recording, reconciling the catalog first.
    pub fn describe(&self, video: &Path) -> ClipSummary {
        if let Ok(clips) = self.scan()
            && let Some(clip) = clips.into_iter().find(|clip| Path::new(&clip.path) == video)
        {
            return clip;
        }
        if let Some(record) = catalog::catalog_root_for(video)
            .and_then(|root| Catalog::load(&root).ok())
            .and_then(|catalog| {
                let relative = catalog::relative_path(&self.root, video)?;
                catalog.clips.into_values().find(|record| record.path == relative)
            })
        {
            return summary_from(&record, video);
        }
        let record = ClipRecord {
            path: catalog::relative_path(&self.root, video).unwrap_or_default(),
            favorite: false,
            file_id: catalog::file_id_of(video),
            fingerprint: catalog::fingerprint(video),
            metadata: fallback_metadata(&self.root, video),
        };
        summary_from(&record, video)
    }

    /// Deletes a clip, its catalog entry and its edits.
    ///
    /// This is an explicit action of the user. Only files inside the library are removed, and
    /// the clip is resolved through its id, so a path from the interface never reaches the
    /// filesystem unchecked.
    pub fn delete(&self, clip_id: &str) -> Result<PathBuf> {
        let path = self.find(clip_id)?;
        let covers = covers_of(&path, clip_id);
        let mut catalog = Catalog::load(&self.root)?;
        remove_recording(&path);
        for cover in covers {
            let _ = std::fs::remove_file(cover);
        }
        catalog.clips.remove(clip_id);
        catalog.save(&self.root)?;
        crate::edits::remove(&self.root, clip_id);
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
        let mut used = self.disk_usage();
        if used <= keep_bytes {
            return Ok(Vec::new());
        }
        let mut catalog = Catalog::load(&self.root)?;
        let mut removed = Vec::new();
        let mut changed = false;
        // The list arrives newest first; the oldest clip is at the end.
        for clip in within.iter().rev() {
            if used <= keep_bytes {
                break;
            }
            if clip.favorite {
                continue;
            }
            let Ok(path) = storage::contained(&self.root, Path::new(&clip.path)) else {
                continue;
            };
            used =
                used.saturating_sub(std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0));
            let covers = covers_of(&path, &clip.clip_id);
            remove_recording(&path);
            for cover in covers {
                let _ = std::fs::remove_file(cover);
            }
            catalog.clips.remove(&clip.clip_id);
            crate::edits::remove(&self.root, &clip.clip_id);
            removed.push(clip.clip_id.clone());
            changed = true;
        }
        if changed {
            catalog.save(&self.root)?;
        }
        Ok(removed)
    }

    /// The bytes of everything in the library, symlinks and hidden metadata excluded.
    pub fn disk_usage(&self) -> u64 {
        walk(&self.root)
            .iter()
            .filter_map(|path| std::fs::metadata(path).ok().map(|metadata| metadata.len()))
            .sum()
    }

    /// Stars or unstars a clip. Starring is confirmed against the real clip id.
    pub fn set_favorite(&self, clip_id: &str, favorite: bool) -> Result<bool> {
        self.scan()?;
        let mut catalog = Catalog::load(&self.root)?;
        let Some(record) = catalog.clips.get_mut(clip_id) else {
            bail!("no clip with the id {clip_id}");
        };
        if record.favorite != favorite {
            record.favorite = favorite;
            catalog.save(&self.root)?;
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
            .and_then(|path| storage::contained(&self.root, &path))
    }

    /// Finds a live clip's file and recorded metadata without preparing media.
    pub fn locate(&self, clip_id: &str) -> Result<(PathBuf, ClipMetadata)> {
        let path = self.find(clip_id)?;
        let metadata = Catalog::load(&self.root)?
            .clips
            .get(clip_id)
            .map(|record| record.metadata.clone())
            .with_context(|| format!("no clip with the id {clip_id}"))?;
        Ok((path, metadata))
    }
}

/// Destination next to a clip for a trimmed copy saved as a new library clip.
pub fn trimmed_copy_destination(video: &Path) -> Result<PathBuf> {
    let folder = video.parent().context("Missing clip folder")?;
    let stem = video
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.trim().is_empty())
        .context("Clip has no filename")?;
    let stem = format!("{stem} (trimmed)");
    let first = folder.join(format!("{stem}.mp4"));
    if !first.exists() {
        return Ok(first);
    }
    for index in 2..=999 {
        let candidate = folder.join(format!("{stem} ({index}).mp4"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Ok(folder.join(format!("{stem} {}.mp4", new_clip_id())))
}

/// The friendly filename of a new recording, numbered when a save lands in the same minute.
fn recording_destination(folder: &Path, extension: &str) -> PathBuf {
    let stem = format!("Laqtah {}", chrono::Local::now().format("%Y-%m-%d %H-%M"));
    let first = folder.join(format!("{stem}.{extension}"));
    if !first.exists() {
        return first;
    }
    for index in 2..=999 {
        let candidate = folder.join(format!("{stem} ({index}).{extension}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    loop {
        let candidate = folder.join(format!("{stem} {}.{extension}", new_clip_id()));
        if !candidate.exists() {
            return candidate;
        }
    }
}

/// Builds a catalog record for a recording.
fn new_record(
    root: &Path,
    video: &Path,
    mut metadata: ClipMetadata,
    favorite: bool,
) -> Result<ClipRecord> {
    let relative = catalog::relative_path(root, video).with_context(|| {
        format!("{} is outside the library root {}", video.display(), root.display())
    })?;
    metadata.clip_id = metadata.clip_id.trim().to_string();
    if metadata.clip_id.is_empty() {
        metadata.clip_id = new_clip_id();
    }
    Ok(ClipRecord {
        path: relative,
        favorite,
        file_id: catalog::file_id_of(video),
        fingerprint: catalog::fingerprint(video),
        metadata,
    })
}

/// Refreshes the cheap identity hints of a record when the file was seen on disk.
fn refresh_record(video: &Path, record: &mut ClipRecord) -> bool {
    let mut changed = false;
    let file_id = catalog::file_id_of(video);
    if file_id.is_some() && record.file_id != file_id {
        record.file_id = file_id;
        changed = true;
    }
    let size = std::fs::metadata(video).ok().map(|metadata| metadata.len());
    let needs_fingerprint = match &record.fingerprint {
        None => true,
        Some(fingerprint) => size.is_some_and(|bytes| bytes != fingerprint.bytes),
    };
    if needs_fingerprint
        && let Some(fingerprint) = catalog::fingerprint(video)
        && record.fingerprint.as_ref() != Some(&fingerprint)
    {
        record.fingerprint = Some(fingerprint);
        changed = true;
    }
    changed
}

/// Builds metadata for a recording that has no catalog entry or legacy sidecar.
fn fallback_metadata(root: &Path, video: &Path) -> ClipMetadata {
    let file = std::fs::metadata(video).ok();
    let created_at_unix = file
        .as_ref()
        .and_then(|metadata| metadata.modified().ok())
        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let summary = crate::editor::probe_summary(video).unwrap_or(ProbeSummary {
        duration_seconds: 0.0,
        width: 0,
        height: 0,
        fps: 0.0,
        audio_labels: Vec::new(),
    });
    let audio_tracks = summary
        .audio_labels
        .iter()
        .enumerate()
        .map(|(index, label)| AudioTrack {
            stream_index: index as u32 + 1,
            source_id: None,
            label: label.clone(),
            codec: String::new(),
            channels: 0,
            sample_rate: 0,
            is_combined: false,
        })
        .collect();
    ClipMetadata {
        clip_id: clip_id_for(video),
        contract_version: CONTRACT_VERSION,
        created_at_unix,
        duration_seconds: summary.duration_seconds,
        width: summary.width,
        height: summary.height,
        fps: summary.fps as u32,
        video_stream_index: 0,
        audio_tracks,
        game: game_from_path(video, root),
    }
}

/// Removes a recording and any legacy sidecars without resolving the path again.
fn remove_recording(path: &Path) {
    if let Err(error) = std::fs::remove_file(path) {
        eprintln!("{} could not be removed: {error:#}", path.display());
    }
    for sidecar in [legacy_metadata_path(path), legacy_title_path(path)] {
        if sidecar.exists() {
            let _ = std::fs::remove_file(sidecar);
        }
    }
}

/// The FNV hash of a clip id, reused wherever a cache file is named after a clip.
pub fn id_hash(clip_id: &str) -> u64 {
    clip_id.bytes().fold(0xcbf29ce484222325u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    })
}

fn covers_dir(video: &Path) -> PathBuf {
    if let Some(root) = catalog::catalog_root_for(video) {
        Catalog::dir(&root).join("covers")
    } else {
        video.parent().map(Path::to_path_buf).unwrap_or_else(|| video.to_path_buf())
    }
}

/// The editable cover stills of a clip, in creation order. Each pick makes a new file so
/// caches cannot serve an older picture once the cover changes.
pub fn covers_of(video: &Path, clip_id: &str) -> Vec<PathBuf> {
    let prefix = format!("cover-{:x}-", id_hash(clip_id));
    let mut dirs = vec![covers_dir(video)];
    if let Some(parent) = video.parent() {
        let legacy = parent.to_path_buf();
        if !dirs.contains(&legacy) {
            dirs.push(legacy);
        }
    }
    let mut covers: Vec<(u64, PathBuf)> = Vec::new();
    let mut seen = BTreeSet::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if !seen.insert(path.clone()) {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
            if !name.starts_with(&prefix) || !name.ends_with(".png") {
                continue;
            }
            let stamp = name.trim_start_matches(&prefix).trim_end_matches(".png");
            let Ok(stamp) = u64::from_str_radix(stamp, 16) else { continue };
            covers.push((stamp, path));
        }
    }
    covers.sort();
    covers.into_iter().map(|(_, path)| path).collect()
}

/// The name of a brand new cover file for a clip.
pub fn next_cover_path(video: &Path, clip_id: &str) -> PathBuf {
    let folder = covers_dir(video);
    let _ = std::fs::create_dir_all(&folder);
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

/// Builds the summary of a clip from its catalog record.
fn summary_from(record: &ClipRecord, path: &Path) -> ClipSummary {
    let metadata = &record.metadata;
    ClipSummary {
        clip_id: metadata.clip_id.clone(),
        path: path.display().to_string(),
        // The video filename is the title; there is no separate title override.
        title: None,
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
        favorite: record.favorite,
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

/// Lists the media files that belong to the library, skipping metadata and export folders.
fn media_files(root: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = walk(root)
        .into_iter()
        .filter(|entry| {
            if entry
                .parent()
                .and_then(|parent| parent.file_name())
                .and_then(|name| name.to_str())
                .is_some_and(|name| name == "Exports" || name == "Capture Inbox")
            {
                return false;
            }
            entry.extension().and_then(|value| value.to_str()).is_some_and(|extension| {
                VIDEO_EXTENSIONS.iter().any(|known| known.eq_ignore_ascii_case(extension))
            })
        })
        .collect();
    files.sort();
    files
}

/// Walks a folder tree, skipping symlinks and the hidden Laqtah metadata folder.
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
            if entry.file_name().to_str().is_some_and(|name| name == catalog::META_DIR) {
                continue;
            }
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

    fn test_metadata(clip_id: &str, game: Option<&str>) -> ClipMetadata {
        ClipMetadata {
            clip_id: clip_id.into(),
            contract_version: CONTRACT_VERSION,
            created_at_unix: 1,
            duration_seconds: 1.0,
            width: 640,
            height: 360,
            fps: 30,
            video_stream_index: 0,
            audio_tracks: Vec::new(),
            game: game.map(ToString::to_string),
        }
    }

    fn test_library(tag: &str) -> (PathBuf, Library) {
        let root = std::env::temp_dir().join(format!("laqtah-{tag}-{}", new_clip_id()));
        let library = Library::new(root.clone());
        library.ensure_root().expect("create the test library");
        (root, library)
    }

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
    fn adopted_recordings_get_friendly_unique_names_and_catalog_entries() {
        let (root, library) = test_library("adopt");
        let inbox = root.join("Capture Inbox");
        std::fs::create_dir_all(&inbox).unwrap();
        let first_source = inbox.join("first.mp4");
        let second_source = inbox.join("second.mp4");
        std::fs::write(&first_source, b"first bytes").unwrap();
        std::fs::write(&second_source, b"second bytes").unwrap();
        let first = library
            .adopt(&first_source, Some("Valorant"), test_metadata("clip-first", Some("Valorant")))
            .unwrap();
        let second = library
            .adopt(&second_source, Some("Valorant"), test_metadata("clip-second", Some("Valorant")))
            .unwrap();
        let first_path = PathBuf::from(&first.path);
        let second_path = PathBuf::from(&second.path);
        let first_name = first_path.file_name().unwrap().to_string_lossy();
        assert!(first_name.starts_with("Laqtah "), "friendly default name: {first_name}");
        assert!(!first_source.exists());
        assert!(!second_source.exists());
        assert_ne!(first_path, second_path, "same-minute collision gets a suffix");
        assert_eq!(first.clip_id, "clip-first");
        assert_eq!(second.clip_id, "clip-second");
        let catalog = Catalog::load(&root).unwrap();
        assert_eq!(catalog.clips.len(), 2);
        assert_eq!(catalog.clips["clip-first"].path, "Valorant/".to_string() + &first_name);
        assert!(!legacy_metadata_path(&first_path).exists());
        assert_eq!(library.scan().unwrap().len(), 2);
        std::fs::remove_dir_all(root).expect("remove the test library");
    }

    #[test]
    fn legacy_sidecars_are_migrated_into_the_hidden_catalog_and_removed() {
        let (root, library) = test_library("migrate");
        let video = root.join("Valorant").join("ace.mp4");
        std::fs::create_dir_all(video.parent().unwrap()).unwrap();
        std::fs::write(&video, b"recording bytes").unwrap();
        let metadata = test_metadata("clip-legacy", Some("Valorant"));
        storage::write_json(&legacy_metadata_path(&video), &metadata).unwrap();
        storage::write_json(&legacy_title_path(&video), &Some("Old title".to_string())).unwrap();

        let clips = library.scan().expect("scan");
        assert_eq!(clips.len(), 1);
        let clip = &clips[0];
        assert_eq!(clip.clip_id, "clip-legacy");
        assert_eq!(clip.game.as_deref(), Some("Valorant"));
        assert_eq!(clip.title, None, "the filename is the title now");
        assert!(!legacy_metadata_path(&video).exists(), "legacy metadata sidecar removed");
        assert!(!legacy_title_path(&video).exists(), "legacy title sidecar removed");
        let catalog = Catalog::load(&root).expect("catalog");
        let record = catalog.clips.get("clip-legacy").expect("catalog entry");
        assert_eq!(record.path, "Valorant/ace.mp4");
        assert!(record.file_id.is_some());
        assert!(record.fingerprint.is_some());
        assert!(Catalog::path(&root).is_file());

        std::fs::remove_dir_all(root).expect("remove the test library");
    }

    #[test]
    fn renaming_a_game_folder_relinks_its_clips_and_keeps_identity() {
        let (root, library) = test_library("folder-rename");
        let original = root.join("Valorant").join("ace.mp4");
        std::fs::create_dir_all(original.parent().unwrap()).unwrap();
        std::fs::write(&original, b"original bytes").unwrap();
        library
            .write_metadata(&original, &test_metadata("clip-ace", Some("Valorant")))
            .expect("write catalog entry");
        library.set_favorite("clip-ace", true).expect("star the clip");
        let before = library.scan().expect("scan before");
        assert!(before[0].favorite);

        let renamed_folder = root.join("Valorant — Competitive");
        std::fs::rename(root.join("Valorant"), &renamed_folder).expect("rename game folder");
        let clips = library.scan().expect("scan after folder rename");
        assert_eq!(clips.len(), 1);
        let clip = &clips[0];
        assert_eq!(clip.clip_id, "clip-ace");
        assert!(clip.favorite);
        assert_eq!(clip.game.as_deref(), Some("Valorant"), "recorded game label stays");
        assert_eq!(
            PathBuf::from(&clip.path),
            renamed_folder.join("ace.mp4"),
            "catalog path follows the renamed folder"
        );
        let catalog = Catalog::load(&root).expect("catalog");
        assert_eq!(catalog.clips["clip-ace"].path, "Valorant — Competitive/ace.mp4");

        std::fs::remove_dir_all(root).expect("remove the test library");
    }

    #[test]
    fn renaming_a_video_file_relinks_it_and_keeps_its_favorite() {
        let (root, library) = test_library("file-rename");
        let original = root.join("Valorant").join("ace.mp4");
        std::fs::create_dir_all(original.parent().unwrap()).unwrap();
        std::fs::write(&original, b"original bytes").unwrap();
        library
            .write_metadata(&original, &test_metadata("clip-ace", Some("Valorant")))
            .expect("write catalog entry");
        library.set_favorite("clip-ace", true).expect("star the clip");

        let renamed = root.join("Valorant").join("clutch ace.mp4");
        std::fs::rename(&original, &renamed).expect("rename video");
        let clips = library.scan().expect("scan after video rename");
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].clip_id, "clip-ace");
        assert!(clips[0].favorite);
        assert_eq!(PathBuf::from(&clips[0].path), renamed);
        assert!(library.find("clip-ace").is_ok(), "the id still resolves");

        std::fs::remove_dir_all(root).expect("remove the test library");
    }

    #[test]
    fn a_unique_fingerprint_relinks_after_file_identity_is_lost() {
        let (root, library) = test_library("fingerprint-relink");
        let original = root.join("Valorant").join("ace.mp4");
        std::fs::create_dir_all(original.parent().unwrap()).unwrap();
        std::fs::write(&original, b"unique recording bytes").unwrap();
        library
            .write_metadata(&original, &test_metadata("clip-ace", Some("Valorant")))
            .expect("write catalog entry");
        library.set_favorite("clip-ace", true).expect("star the clip");

        // Simulate a copy that lost its OS file identity, as after moving to another drive.
        let moved = root.join("FPS clips").join("ace.mp4");
        std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
        std::fs::write(&moved, b"unique recording bytes").unwrap();
        std::fs::remove_file(&original).unwrap();
        let mut catalog = Catalog::load(&root).unwrap();
        catalog.clips.get_mut("clip-ace").unwrap().file_id = None;
        catalog.save(&root).unwrap();

        let clips = library.scan().expect("scan after move");
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].clip_id, "clip-ace");
        assert!(clips[0].favorite);
        assert_eq!(PathBuf::from(&clips[0].path), moved);
        let catalog = Catalog::load(&root).unwrap();
        assert_eq!(catalog.clips["clip-ace"].path, "FPS clips/ace.mp4");

        std::fs::remove_dir_all(root).expect("remove the test library");
    }

    #[test]
    fn a_copy_is_a_new_clip_when_the_original_is_still_present() {
        let (root, library) = test_library("copy");
        let original = root.join("Valorant").join("ace.mp4");
        std::fs::create_dir_all(original.parent().unwrap()).unwrap();
        std::fs::write(&original, b"same bytes").unwrap();
        library
            .write_metadata(&original, &test_metadata("clip-ace", Some("Valorant")))
            .expect("write catalog entry");
        library.set_favorite("clip-ace", true).expect("star the clip");

        let copy = root.join("Valorant").join("ace copy.mp4");
        std::fs::write(&copy, b"same bytes").unwrap();
        let clips = library.scan().expect("scan with copy");
        assert_eq!(clips.len(), 2);
        let original_clip = clips.iter().find(|clip| clip.clip_id == "clip-ace").unwrap();
        assert!(original_clip.favorite, "the original keeps its star");
        assert_eq!(PathBuf::from(&original_clip.path), original);
        let copy_clip = clips.iter().find(|clip| clip.clip_id != "clip-ace").unwrap();
        assert!(!copy_clip.favorite, "the copy is a fresh clip");

        std::fs::remove_dir_all(root).expect("remove the test library");
    }

    #[test]
    fn ambiguous_fingerprint_matches_are_not_guessed() {
        let (root, library) = test_library("ambiguous");
        let original = root.join("Valorant").join("ace.mp4");
        std::fs::create_dir_all(original.parent().unwrap()).unwrap();
        std::fs::write(&original, b"identical bytes").unwrap();
        library
            .write_metadata(&original, &test_metadata("clip-ace", Some("Valorant")))
            .expect("write catalog entry");
        library.set_favorite("clip-ace", true).expect("star the clip");

        let copy_one = root.join("Valorant").join("ace one.mp4");
        let copy_two = root.join("Valorant").join("ace two.mp4");
        std::fs::write(&copy_one, b"identical bytes").unwrap();
        std::fs::write(&copy_two, b"identical bytes").unwrap();
        std::fs::remove_file(&original).unwrap();
        let mut catalog = Catalog::load(&root).unwrap();
        catalog.clips.get_mut("clip-ace").unwrap().file_id = None;
        catalog.save(&root).unwrap();

        let clips = library.scan().expect("scan with ambiguous copies");
        assert_eq!(clips.len(), 2, "both copies appear as new clips");
        assert!(clips.iter().all(|clip| clip.clip_id != "clip-ace"), "no copy steals the id");
        assert!(clips.iter().all(|clip| !clip.favorite), "no copy inherits the star");
        let catalog = Catalog::load(&root).unwrap();
        assert_eq!(
            catalog.clips["clip-ace"].path, "Valorant/ace.mp4",
            "the missing entry stays dormant rather than being attached to the wrong file"
        );

        std::fs::remove_dir_all(root).expect("remove the test library");
    }

    #[test]
    fn missing_clips_are_kept_dormant_and_relink_when_they_return() {
        let (root, library) = test_library("dormant");
        let video = root.join("Valorant").join("ace.mp4");
        std::fs::create_dir_all(video.parent().unwrap()).unwrap();
        std::fs::write(&video, b"returning bytes").unwrap();
        library
            .write_metadata(&video, &test_metadata("clip-ace", Some("Valorant")))
            .expect("write catalog entry");
        library.set_favorite("clip-ace", true).expect("star the clip");

        let outside = root.with_extension("outside.mp4");
        std::fs::rename(&video, &outside).unwrap();
        assert!(library.scan().expect("scan while moved out").is_empty());

        std::fs::rename(&outside, &video).unwrap();
        let clips = library.scan().expect("scan after return");
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].clip_id, "clip-ace");
        assert!(clips[0].favorite);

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
            library
                .write_metadata(&video, &metadata(id, created))
                .expect("write the catalog entry");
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
