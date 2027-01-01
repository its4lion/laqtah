//! Validated, persistent, undoable edits. Recordings are never modified.
//!
//! Editor edits live in the hidden library catalog folder (`<root>/.laqtah/editor/`) keyed by the
//! stable clip id, so they travel with the library. Standalone drafts live beside them in
//! `<root>/.laqtah/drafts/`, each with its own id and timestamps.
use crate::catalog::{self, Catalog};
use anyhow::{Context, Result, bail};
use laqtah_contract::{EditModel, EditorDraft, PreparedClip, TrackEdit};
use laqtah_storage::storage;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
pub const MIN_TRIM_SECONDS: f64 = 0.03;

/// Folder under the hidden catalog folder that holds durable soft-deleted items.
pub const TRASH_DIR: &str = "trash";
const TRASH_VERSION: u32 = 1;

pub fn initial(clip: &PreparedClip) -> EditModel {
    let streams = clip.tracks.iter().map(|track| track.stream_index).collect::<Vec<_>>();
    initial_for(&clip.clip_id, clip.duration_seconds, &streams)
}

/// Default edits for a clip described by its metadata, without preparing its media.
pub fn initial_for(clip_id: &str, duration: f64, streams: &[u32]) -> EditModel {
    EditModel {
        clip_id: clip_id.to_string(),
        trim_start: 0.0,
        trim_end: duration,
        tracks: streams.iter().map(|&stream_index| TrackEdit::neutral(stream_index)).collect(),
        version: 1,
        segments: Vec::new(),
        sources: Vec::new(),
        settings: Default::default(),
        texts: Vec::new(),
        graphics: Vec::new(),
        captions: Vec::new(),
        markers: Vec::new(),
        audio_detached: false,
        audio_clips: Vec::new(),
    }
}
pub fn validate(model: &EditModel, duration: f64, streams: &[u32]) -> Result<()> {
    let spans = model.spans();
    if spans.is_empty() {
        bail!("Choose a non-empty trim inside the recording");
    }
    if model.sources.len() > 32 || model.sources.iter().any(|source| source.trim().is_empty()) || {
        let mut unique = std::collections::HashSet::new();
        !model.sources.iter().all(|source| unique.insert(source.as_str()))
    } {
        bail!("Invalid source list");
    }
    if spans.len() > 2000 {
        bail!("Too many timeline segments");
    }
    for span in &spans {
        if !span.start.is_finite()
            || !span.end.is_finite()
            || !span.speed.is_finite()
            || (span.speed != 0.0 && !(0.1..=8.0).contains(&span.speed))
            || !span.gap_before.is_finite()
            || !(0.0..=86_400.0).contains(&span.gap_before)
            || span.start < 0.0
            || (span.source == 0 && span.end > duration + 0.05)
            || span.end - span.start < 0.01
            || usize::from(span.source) > model.sources.len()
        {
            bail!("Invalid video segment timing or source");
        }
        if !span.transition_seconds.is_finite()
            || !(0.05..=5.0).contains(&span.transition_seconds)
            || !span.transform.scale.is_finite()
            || !(0.1..=8.0).contains(&span.transform.scale)
            || !span.transform.offset_x.is_finite()
            || !span.transform.offset_y.is_finite()
            || !(-0.5..=0.5).contains(&span.transform.offset_x)
            || !(-0.5..=0.5).contains(&span.transform.offset_y)
            || !span.transform.rotation.is_finite()
            || !(-3600.0..=3600.0).contains(&span.transform.rotation)
        {
            bail!("Invalid video transform or transition");
        }
        if !span.volume.is_finite()
            || !(0.0..=2.0).contains(&span.volume)
            || !span.fade_in.is_finite()
            || !span.fade_out.is_finite()
            || !(0.0..=10.0).contains(&span.fade_in)
            || !(0.0..=10.0).contains(&span.fade_out)
        {
            bail!("Invalid segment audio envelope");
        }
    }
    if !model.settings.fade_in.is_finite()
        || !model.settings.fade_out.is_finite()
        || !(0.0..=10.0).contains(&model.settings.fade_in)
        || !(0.0..=10.0).contains(&model.settings.fade_out)
        || !model.settings.colour.brightness.is_finite()
        || !model.settings.colour.contrast.is_finite()
        || !model.settings.colour.saturation.is_finite()
        || !(-1.0..=1.0).contains(&model.settings.colour.brightness)
        || !(-1.0..=1.0).contains(&model.settings.colour.contrast)
        || !(0.0..=2.0).contains(&model.settings.colour.saturation)
    {
        bail!("Invalid clip settings");
    }
    let total = model.duration();
    if !total.is_finite() || total + 1e-9 < MIN_TRIM_SECONDS {
        bail!("Choose a non-empty trim inside the recording");
    }
    let mut seen = std::collections::HashSet::new();
    for track in &model.tracks {
        if !streams.contains(&track.stream_index) || !seen.insert(track.stream_index) {
            bail!("Invalid audio stream");
        }
        let volume_ok = track.volume.is_finite() && (0.0..=2.0).contains(&track.volume);
        let keys_ok = track.keyframes.len() <= 512
            && track.keyframes.iter().all(|key| {
                key.at.is_finite()
                    && (0.0..=86_400.0).contains(&key.at)
                    && key.volume.is_finite()
                    && (0.0..=2.0).contains(&key.volume)
            });
        if !volume_ok || !keys_ok {
            bail!("Invalid audio track mix");
        }
    }
    if seen.len() != streams.len() {
        bail!("The edit must describe every independent track");
    }
    if !model.audio_detached && !model.audio_clips.is_empty() {
        bail!("Linked audio cannot contain independent audio clips");
    }
    if model.audio_clips.len() > 4000 {
        bail!("Too many audio clips");
    }
    let mut audio_ids = std::collections::HashSet::new();
    for clip in &model.audio_clips {
        let source = usize::from(clip.source);
        let source_ok =
            source <= model.sources.len() && (source > 0 || streams.contains(&clip.stream_index));
        let timing_ok = clip.start.is_finite()
            && clip.end.is_finite()
            && clip.source_start.is_finite()
            && clip.source_end.is_finite()
            && clip.speed.is_finite()
            && clip.start >= 0.0
            && clip.end <= 86_400.0
            && clip.end - clip.start >= MIN_TRIM_SECONDS - 1e-9
            && clip.source_start >= 0.0
            && clip.source_end <= 86_400.0
            && clip.source_end - clip.source_start > 1e-4
            && (0.1..=8.0).contains(&clip.speed)
            && clip.volume.is_finite()
            && (0.0..=2.0).contains(&clip.volume)
            && clip.fade_in.is_finite()
            && clip.fade_out.is_finite()
            && (0.0..=10.0).contains(&clip.fade_in)
            && (0.0..=10.0).contains(&clip.fade_out)
            && clip.transition_fade_in.is_finite()
            && clip.transition_fade_out.is_finite()
            && (0.0..=10.0).contains(&clip.transition_fade_in)
            && (0.0..=10.0).contains(&clip.transition_fade_out)
            && (source > 0 || clip.source_end <= duration + 0.05);
        let length_ok = {
            let expected = (clip.source_end - clip.source_start).max(0.0) / clip.speed.max(0.001);
            ((clip.end - clip.start) - expected).abs() <= 0.05
        };
        if clip.id.is_empty()
            || clip.id.len() > 80
            || !audio_ids.insert(clip.id.as_str())
            || !source_ok
            || !timing_ok
            || !length_ok
        {
            bail!("Invalid audio clip");
        }
    }
    if !model.texts.is_empty() && model.texts.len() > 100 {
        bail!("Too many text overlays");
    }
    let color_ok = |color: &str| {
        color.len() == 7
            && color.starts_with('#')
            && color[1..].chars().all(|c| c.is_ascii_hexdigit())
    };
    let mut ids = std::collections::HashSet::new();
    for text in &model.texts {
        let keyframes_ok = text.keyframes.len() <= 32
            && text.keyframes.windows(2).all(|pair| pair[0].at <= pair[1].at)
            && text.keyframes.iter().all(|key| {
                key.at.is_finite()
                    && key.at >= 0.0
                    && key.at <= (text.end - text.start) + 0.05
                    && key.x.is_finite()
                    && key.y.is_finite()
                    && (0.0..=1.0).contains(&key.x)
                    && (0.0..=1.0).contains(&key.y)
                    && key.scale.is_finite()
                    && (0.1..=4.0).contains(&key.scale)
                    && key.opacity.is_finite()
                    && (0.0..=1.0).contains(&key.opacity)
            });
        if text.id.is_empty()
            || text.id.len() > 80
            || !ids.insert(text.id.as_str())
            || text.text.chars().count() > 2000
            || !text.start.is_finite()
            || !text.end.is_finite()
            || text.start < 0.0
            || text.end > total + 0.05
            || text.end - text.start < 0.02
            || !text.x.is_finite()
            || !text.y.is_finite()
            || !(0.0..=1.0).contains(&text.x)
            || !(0.0..=1.0).contains(&text.y)
            || !text.size.is_finite()
            || !(0.005..=0.5).contains(&text.size)
            || !text.opacity.is_finite()
            || !(0.0..=1.0).contains(&text.opacity)
            || !(100..=900).contains(&text.weight)
            || !color_ok(&text.color)
            || !keyframes_ok
        {
            bail!("Invalid text overlay");
        }
    }
    if model.graphics.len() > 60 {
        bail!("Too many graphic overlays");
    }
    for graphic in &model.graphics {
        let kind_ok = match graphic.kind {
            laqtah_contract::GraphicKind::Image => {
                !graphic.path.trim().is_empty() && graphic.path.len() <= 4096
            }
            laqtah_contract::GraphicKind::Sticker => {
                !graphic.sticker.trim().is_empty() && graphic.sticker.chars().count() <= 8
            }
            laqtah_contract::GraphicKind::Shape | laqtah_contract::GraphicKind::BlurBox => true,
        };
        if graphic.id.is_empty()
            || graphic.id.len() > 80
            || !ids.insert(graphic.id.as_str())
            || !kind_ok
            || !graphic.start.is_finite()
            || !graphic.end.is_finite()
            || graphic.start < 0.0
            || graphic.end > total + 0.05
            || graphic.end - graphic.start < 0.02
            || !graphic.x.is_finite()
            || !graphic.y.is_finite()
            || !(0.0..=1.0).contains(&graphic.x)
            || !(0.0..=1.0).contains(&graphic.y)
            || !graphic.width.is_finite()
            || !graphic.height.is_finite()
            || !(0.005..=1.0).contains(&graphic.width)
            || !(0.005..=1.0).contains(&graphic.height)
            || !graphic.opacity.is_finite()
            || !(0.0..=1.0).contains(&graphic.opacity)
            || !color_ok(&graphic.color)
            || !graphic.blur.is_finite()
            || !(1.0..=80.0).contains(&graphic.blur)
            || !graphic.radius.is_finite()
            || !(0.0..=0.5).contains(&graphic.radius)
        {
            bail!("Invalid graphic overlay");
        }
    }
    if model.captions.len() > 500 {
        bail!("Too many captions");
    }
    for caption in &model.captions {
        if caption.id.is_empty()
            || caption.id.len() > 80
            || !ids.insert(caption.id.as_str())
            || caption.text.trim().is_empty()
            || caption.text.chars().count() > 1000
            || !caption.start.is_finite()
            || !caption.end.is_finite()
            || caption.start < 0.0
            || caption.end > total + 0.05
            || caption.end - caption.start < 0.02
        {
            bail!("Invalid caption cue");
        }
    }
    if model.markers.len() > 1000
        || model
            .markers
            .iter()
            .any(|seconds| !seconds.is_finite() || *seconds < 0.0 || *seconds > total + 0.05)
    {
        bail!("Invalid timeline marker");
    }
    Ok(())
}

/// Validates a draft without loading its source media. Extra-source span ranges are checked
/// against the draft's loose primary bound, which is enough to reject corrupt numeric data.
pub fn validate_draft(draft: &EditorDraft) -> Result<()> {
    if draft.draft_id.trim().is_empty() || draft.clip_id.trim().is_empty() {
        bail!("Draft is missing its id or source clip");
    }
    if draft.edits.clip_id != draft.clip_id {
        bail!("Draft source id does not match its edit model");
    }
    let streams: Vec<u32> = draft.edits.tracks.iter().map(|track| track.stream_index).collect();
    let primary_end = draft
        .edits
        .segments
        .iter()
        .filter(|span| span.source == 0)
        .map(|span| span.end)
        .fold(0.0_f64, f64::max);
    let duration = draft.edits.trim_end.max(primary_end).max(0.0);
    validate(&draft.edits, duration, &streams)
}

/// Path of a clip's edits inside a library root's hidden catalog folder.
pub fn path_in(root: &Path, clip_id: &str) -> PathBuf {
    Catalog::dir(root).join("editor").join(format!("{}.json", key(clip_id)))
}

/// Saves the edits of a clip. `video` is the recording path, which locates the catalog root.
pub fn save(model: &EditModel, video: &Path) -> Result<()> {
    let root = catalog::catalog_root_for(video).context("Clip is not inside a Laqtah library")?;
    storage::write_json(&path_in(&root, &model.clip_id), model)
}

pub fn load(clip: &PreparedClip) -> EditModel {
    let streams = clip.tracks.iter().map(|track| track.stream_index).collect::<Vec<_>>();
    load_for(Path::new(&clip.path), &clip.clip_id, clip.duration_seconds, &streams)
}

/// Reads saved edits without a prepared clip. The viewer uses the catalog's duration and
/// stream indices, so opening a clip never extracts audio.
pub fn load_for(video: &Path, clip_id: &str, duration: f64, streams: &[u32]) -> EditModel {
    let Some(model) = catalog::catalog_root_for(video)
        .and_then(|root| storage::read_json::<EditModel>(&path_in(&root, clip_id)).ok())
    else {
        return initial_for(clip_id, duration, streams);
    };
    if model.clip_id == clip_id {
        let mut model = model;
        if validate(&model, duration, streams).is_ok() {
            model.sync_trim_bounds();
            strip_legacy_visual_settings(&mut model);
            return model;
        }
    }
    initial_for(clip_id, duration, streams)
}

/// Drops legacy Clip-tab colour grading and clip-wide fades, which no longer have editor
/// controls, so preview, viewer and export all agree on what is applied.
pub fn strip_legacy_visual_settings(edits: &mut EditModel) {
    edits.settings.fade_in = 0.0;
    edits.settings.fade_out = 0.0;
    edits.settings.colour = laqtah_contract::ColourAdjust::default();
}

/// Removes a clip's edits from the library catalog.
pub fn remove(root: &Path, clip_id: &str) {
    let path = path_in(root, clip_id);
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
}

/// Folder holding standalone editor drafts inside the hidden library catalog.
pub fn drafts_dir(root: &Path) -> PathBuf {
    Catalog::dir(root).join("drafts")
}

/// Durable trash folder shared by soft-deleted clips and standalone drafts.
pub fn trash_dir(root: &Path) -> PathBuf {
    Catalog::dir(root).join(TRASH_DIR)
}

/// Folder holding soft-deleted standalone drafts.
pub fn drafts_trash_dir(root: &Path) -> PathBuf {
    trash_dir(root).join("drafts")
}

pub(crate) fn draft_path(root: &Path, draft_id: &str) -> PathBuf {
    drafts_dir(root).join(format!("{}.json", key(draft_id)))
}

/// Manifest stored beside the archived JSON of one soft-deleted draft.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DraftTrashManifest {
    pub version: u32,
    pub draft_id: String,
    pub clip_id: String,
    pub trashed_at_unix: u64,
    /// File inside the trash entry holding the draft JSON.
    pub payload: String,
}

/// Moves a file to a new path, creating the destination folder when needed.
pub(crate) fn move_file(source: &Path, destination: &Path) -> Result<()> {
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    std::fs::rename(source, destination).with_context(|| {
        format!("Could not move {} to {}", source.display(), destination.display())
    })
}

fn draft_trash_entries(root: &Path) -> Vec<(PathBuf, DraftTrashManifest)> {
    let Ok(entries) = std::fs::read_dir(drafts_trash_dir(root)) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Ok(manifest) = storage::read_json::<DraftTrashManifest>(&path.join("manifest.json"))
        else {
            continue;
        };
        found.push((path, manifest));
    }
    found.sort_by(|a, b| b.1.trashed_at_unix.cmp(&a.1.trashed_at_unix).then_with(|| a.0.cmp(&b.0)));
    found
}

/// Saves a standalone draft under its own id without touching the source clip's edits.
pub fn save_draft(root: &Path, draft: &EditorDraft) -> Result<()> {
    if draft.draft_id.trim().is_empty() || draft.clip_id.trim().is_empty() {
        bail!("Draft is missing its id or source clip");
    }
    storage::write_json(&draft_path(root, &draft.draft_id), draft)
}

/// Lists saved standalone drafts, newest edit first. Invalid or partial files are skipped.
pub fn list_drafts(root: &Path) -> Vec<EditorDraft> {
    let Ok(entries) = std::fs::read_dir(drafts_dir(root)) else {
        return Vec::new();
    };
    let mut drafts: Vec<EditorDraft> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension().and_then(|extension| extension.to_str()) == Some("json")
                && !path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with('.'))
        })
        .filter_map(|path| storage::read_json::<EditorDraft>(&path).ok())
        .filter(|draft| validate_draft(draft).is_ok())
        .map(|mut draft| {
            strip_legacy_visual_settings(&mut draft.edits);
            draft
        })
        .collect();
    drafts.sort_by(|a, b| {
        b.updated_at_unix
            .cmp(&a.updated_at_unix)
            .then_with(|| b.created_at_unix.cmp(&a.created_at_unix))
    });
    drafts
}

/// Whether a live draft JSON file exists for `draft_id`.
pub fn draft_exists(root: &Path, draft_id: &str) -> bool {
    draft_path(root, draft_id).is_file()
}

/// Moves one standalone draft into durable trash under `.laqtah/trash/drafts/`.
pub fn trash_draft(root: &Path, draft_id: &str) -> Result<EditorDraft> {
    if draft_id.trim().is_empty() {
        bail!("Choose a draft to delete");
    }
    let source = draft_path(root, draft_id);
    if !source.is_file() {
        bail!("no draft with the id {draft_id}");
    }
    let draft: EditorDraft =
        storage::read_json(&source).with_context(|| format!("Failed to read draft {draft_id}"))?;
    if draft.draft_id != draft_id {
        bail!("the draft file does not match the id {draft_id}");
    }
    let entry =
        drafts_trash_dir(root).join(format!("{}-{}", key(draft_id), storage::new_clip_id()));
    std::fs::create_dir_all(&entry)?;
    let payload_name = "draft.json";
    let payload_path = entry.join(payload_name);
    if let Err(error) = move_file(&source, &payload_path) {
        let _ = std::fs::remove_dir_all(&entry);
        return Err(error);
    }
    let manifest = DraftTrashManifest {
        version: TRASH_VERSION,
        draft_id: draft.draft_id.clone(),
        clip_id: draft.clip_id.clone(),
        trashed_at_unix: storage::unix_seconds(),
        payload: payload_name.to_string(),
    };
    if let Err(error) = storage::write_json(&entry.join("manifest.json"), &manifest) {
        let _ = std::fs::rename(&payload_path, &source);
        let _ = std::fs::remove_dir_all(&entry);
        return Err(error);
    }
    Ok(draft)
}

/// Restores a soft-deleted standalone draft to the live drafts folder.
pub fn restore_draft(root: &Path, draft_id: &str) -> Result<EditorDraft> {
    if draft_id.trim().is_empty() {
        bail!("Choose a draft to restore");
    }
    let (entry, manifest) = draft_trash_entries(root)
        .into_iter()
        .find(|(_, manifest)| manifest.draft_id == draft_id)
        .with_context(|| format!("no deleted draft with the id {draft_id}"))?;
    if manifest.version > TRASH_VERSION {
        bail!("the deleted draft was saved by a newer Laqtah version");
    }
    let source = catalog::resolve_path(&entry, &manifest.payload)
        .with_context(|| format!("invalid trash path for draft {draft_id}"))?;
    let draft = restore_archived_draft(root, draft_id, &source)?;
    std::fs::remove_dir_all(&entry)
        .with_context(|| format!("Could not remove {}", entry.display()))?;
    Ok(draft)
}

/// Permanently removes trashed copies of a standalone draft.
pub fn purge_draft(root: &Path, draft_id: &str) -> Result<()> {
    let entries: Vec<PathBuf> = draft_trash_entries(root)
        .into_iter()
        .filter(|(_, manifest)| manifest.draft_id == draft_id)
        .map(|(entry, _)| entry)
        .collect();
    if entries.is_empty() {
        bail!("no deleted draft with the id {draft_id}");
    }
    for entry in entries {
        std::fs::remove_dir_all(&entry)
            .with_context(|| format!("Could not remove {}", entry.display()))?;
    }
    Ok(())
}

/// Permanently removes standalone draft trash entries deleted at or before `cutoff_unix`.
pub fn purge_expired_drafts(root: &Path, cutoff_unix: u64) -> usize {
    let mut removed = 0;
    for (entry, manifest) in draft_trash_entries(root) {
        if manifest.version <= TRASH_VERSION
            && manifest.trashed_at_unix <= cutoff_unix
            && std::fs::remove_dir_all(&entry).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

/// Moves one live draft's JSON file to an explicit archive path for a clip trash entry.
pub(crate) fn archive_draft_to(
    root: &Path,
    draft_id: &str,
    destination: &Path,
) -> Result<EditorDraft> {
    let source = draft_path(root, draft_id);
    if !source.is_file() {
        bail!("no draft with the id {draft_id}");
    }
    let draft: EditorDraft =
        storage::read_json(&source).with_context(|| format!("Failed to read draft {draft_id}"))?;
    if draft.draft_id != draft_id {
        bail!("the draft file does not match the id {draft_id}");
    }
    move_file(&source, destination)?;
    Ok(draft)
}

/// Moves an archived draft JSON file back into the live drafts folder.
pub(crate) fn restore_archived_draft(
    root: &Path,
    draft_id: &str,
    source: &Path,
) -> Result<EditorDraft> {
    if draft_id.trim().is_empty() {
        bail!("Choose a draft to restore");
    }
    if !source.is_file() {
        bail!("the trashed draft for {draft_id} is missing");
    }
    let draft: EditorDraft = storage::read_json(source)
        .with_context(|| format!("Failed to read trashed draft {draft_id}"))?;
    if draft.draft_id != draft_id {
        bail!("the trashed draft does not match the id {draft_id}");
    }
    let destination = draft_path(root, draft_id);
    if destination.exists() {
        bail!("a draft with the id {draft_id} already exists");
    }
    move_file(source, &destination)?;
    Ok(draft)
}

/// Moves one standalone draft to durable trash. Kept for callers that only need removal.
pub fn remove_draft(root: &Path, draft_id: &str) {
    let _ = trash_draft(root, draft_id);
}

/// Moves every standalone draft that references a deleted recording into durable trash.
pub fn remove_drafts_for_clip(root: &Path, clip_id: &str) {
    for draft in list_drafts(root) {
        if draft.clip_id == clip_id {
            let _ = trash_draft(root, &draft.draft_id);
        }
    }
}

fn key(id: &str) -> String {
    format!(
        "{:x}",
        id.bytes()
            .fold(0xcbf29ce484222325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3))
    )
}
#[derive(Default)]
pub struct History {
    undo: Vec<EditModel>,
    redo: Vec<EditModel>,
}

impl History {
    pub fn record(&mut self, before: &EditModel) {
        self.undo.push(before.clone());
        if self.undo.len() > 100 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }
    pub fn undo(&mut self, current: &EditModel) -> Option<EditModel> {
        let last = self.undo.pop()?;
        self.redo.push(current.clone());
        Some(last)
    }
    pub fn redo(&mut self, current: &EditModel) -> Option<EditModel> {
        let next = self.redo.pop()?;
        self.undo.push(current.clone());
        Some(next)
    }
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use laqtah_contract::{PreparedClip, PreparedTrack};

    #[test]
    fn edits_round_trip_inside_the_hidden_library_folder() {
        let root = std::env::temp_dir()
            .join(format!("laqtah-edits-{}", laqtah_storage::storage::new_clip_id()));
        let video = root.join("Valorant").join("ace.mp4");
        std::fs::create_dir_all(video.parent().unwrap()).unwrap();
        std::fs::write(&video, b"video bytes").unwrap();
        Catalog::default().save(&root).unwrap();
        let clip = PreparedClip {
            clip_id: "clip-ace".into(),
            path: video.to_string_lossy().into_owned(),
            duration_seconds: 10.0,
            width: 1920,
            height: 1080,
            tracks: vec![PreparedTrack {
                stream_index: 1,
                label: "Game".into(),
                audio_path: String::new(),
                duration_seconds: 10.0,
                min: Vec::new(),
                max: Vec::new(),
                rms: Vec::new(),
            }],
        };
        let mut model = initial(&clip);
        model.trim_start = 1.25;
        model.trim_end = 4.5;
        model.tracks[0].muted = true;
        save(&model, &video).expect("save edits");
        assert!(path_in(&root, "clip-ace").is_file(), "editor edits live under .laqtah/editor");
        assert_eq!(load(&clip), model);
        remove(&root, "clip-ace");
        assert!(!path_in(&root, "clip-ace").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn legacy_clip_wide_fades_and_colour_are_dropped_on_load() {
        let root = std::env::temp_dir()
            .join(format!("laqtah-legacy-visual-{}", laqtah_storage::storage::new_clip_id()));
        let video = root.join("Valorant").join("ace.mp4");
        std::fs::create_dir_all(video.parent().unwrap()).unwrap();
        std::fs::write(&video, b"video bytes").unwrap();
        Catalog::default().save(&root).unwrap();
        let mut model = initial_for("clip-legacy", 10.0, &[1]);
        model.settings.fade_in = 1.5;
        model.settings.fade_out = 2.0;
        model.settings.colour =
            laqtah_contract::ColourAdjust { brightness: 0.2, contrast: 0.3, saturation: 1.4 };
        save(&model, &video).expect("save legacy edits");
        let loaded = load_for(&video, "clip-legacy", 10.0, &[1]);
        assert_eq!(loaded.settings.fade_in, 0.0);
        assert_eq!(loaded.settings.fade_out, 0.0);
        assert!(loaded.settings.colour.is_neutral());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn legacy_edit_json_loads_and_new_segments_and_text_validate() -> Result<()> {
        let legacy: EditModel = serde_json::from_str(
            r##"{"clip_id":"clip-a","trim_start":1.0,"trim_end":4.0,"tracks":[{"stream_index":1,"gain_db":-2.0,"muted":false}],"version":3}"##,
        )?;
        assert!(legacy.segments.is_empty());
        assert!(legacy.texts.is_empty());
        assert_eq!(legacy.duration(), 3.0);
        assert_eq!(legacy.tracks[0].volume, 1.0);
        assert!(!legacy.tracks[0].mono);
        assert!(legacy.tracks[0].keyframes.is_empty());
        validate(&legacy, 10.0, &[1])?;

        let legacy_segment: laqtah_contract::EditSegment = serde_json::from_str(
            r#"{"start":0.0,"end":2.0,"source":0,"gap_before":0.0,"speed":1.0,"reverse":false,"transition":"none","transition_seconds":0.5}"#,
        )?;
        assert!(legacy_segment.transform.is_identity());
        assert_eq!(legacy_segment.volume, 1.0);
        assert_eq!(legacy_segment.fade_in, 0.0);
        assert_eq!(legacy_segment.fade_out, 0.0);

        let mut split = legacy.clone();
        split.segments = vec![
            laqtah_contract::EditSegment::new(0.5, 2.0),
            laqtah_contract::EditSegment::new(5.0, 7.5),
        ];
        split.texts = vec![laqtah_contract::TextOverlay {
            id: "text-1".into(),
            text: "GG WP".into(),
            start: 0.5,
            end: 3.0,
            layer: 0,
            x: 0.5,
            y: 0.7,
            size: 0.09,
            color: "#ff7a45".into(),
            font: laqtah_contract::TextFont::Sans,
            weight: 700,
            outline: true,
            opacity: 1.0,
            keyframes: Vec::new(),
        }];
        assert_eq!(split.duration(), 4.0);
        validate(&split, 10.0, &[1])?;
        let mut unknown_source = split.clone();
        unknown_source.segments[0].source = 1;
        assert!(validate(&unknown_source, 10.0, &[1]).is_err());
        let mut bad_text = split.clone();
        bad_text.texts[0].end = 4.5;
        assert!(validate(&bad_text, 10.0, &[1]).is_err());
        let mut bad_color = split;
        bad_color.texts[0].color = "orange".into();
        assert!(validate(&bad_color, 10.0, &[1]).is_err());
        Ok(())
    }

    #[test]
    fn speed_reverse_freeze_graphics_and_captions_validate() -> Result<()> {
        let mut model = initial_for("clip", 10.0, &[1]);
        model.segments = vec![
            laqtah_contract::EditSegment {
                start: 2.0,
                end: 6.0,
                source: 0,
                gap_before: 0.0,
                speed: 2.0,
                reverse: false,
                transition: laqtah_contract::TransitionKind::None,
                transition_seconds: 0.5,
                transform: Default::default(),
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
            },
            laqtah_contract::EditSegment {
                start: 1.0,
                end: 3.0,
                source: 0,
                gap_before: 0.0,
                speed: 1.0,
                reverse: true,
                transition: laqtah_contract::TransitionKind::None,
                transition_seconds: 0.5,
                transform: Default::default(),
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
            },
            laqtah_contract::EditSegment {
                start: 4.0,
                end: 5.0,
                source: 0,
                gap_before: 0.0,
                speed: 0.0,
                reverse: false,
                transition: laqtah_contract::TransitionKind::None,
                transition_seconds: 0.5,
                transform: Default::default(),
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
            },
        ];
        assert!((model.duration() - 5.0).abs() < 1e-9);
        assert_eq!(model.timeline_to_source(1.0), Some(4.0));
        assert_eq!(model.timeline_to_source(3.0), Some(2.0));
        assert_eq!(model.timeline_to_source(4.5), Some(4.0));
        assert_eq!(model.source_to_timeline(5.0), Some(1.5));
        assert_eq!(model.source_to_timeline(1.5), Some(3.5));
        validate(&model, 10.0, &[1])?;

        model.graphics = vec![laqtah_contract::GraphicOverlay {
            id: "shape-1".into(),
            kind: laqtah_contract::GraphicKind::Shape,
            start: 0.5,
            end: 2.0,
            layer: 0,
            x: 0.5,
            y: 0.5,
            width: 0.3,
            height: 0.2,
            opacity: 0.8,
            color: "#ff7a45".into(),
            shape: laqtah_contract::ShapeKind::Ellipse,
            path: String::new(),
            sticker: "★".into(),
            blur: 20.0,
            radius: 0.1,
        }];
        model.captions = vec![laqtah_contract::CaptionCue {
            id: "caption-1".into(),
            start: 0.5,
            end: 3.0,
            text: "Hello".into(),
            layer: 0,
        }];
        validate(&model, 10.0, &[1])?;

        let mut bad_speed = model.clone();
        bad_speed.segments[0].speed = f64::NAN;
        assert!(validate(&bad_speed, 10.0, &[1]).is_err());
        let mut bad_speed = model.clone();
        bad_speed.segments[0].speed = 20.0;
        assert!(validate(&bad_speed, 10.0, &[1]).is_err());
        let mut bad_gap = model.clone();
        bad_gap.segments[0].gap_before = -1.0;
        assert!(validate(&bad_gap, 10.0, &[1]).is_err());
        let mut bad_transform = model.clone();
        bad_transform.segments[0].transform.scale = 0.0;
        assert!(validate(&bad_transform, 10.0, &[1]).is_err());
        bad_transform.segments[0].transform.scale = 1.5;
        bad_transform.segments[0].transform.offset_x = -0.25;
        bad_transform.segments[0].transform.offset_y = 0.25;
        bad_transform.segments[0].transform.rotation = 45.0;
        validate(&bad_transform, 10.0, &[1])?;
        let mut bad_volume = model.clone();
        bad_volume.segments[0].volume = 3.0;
        assert!(validate(&bad_volume, 10.0, &[1]).is_err());
        let mut bad_fade = model.clone();
        bad_fade.segments[0].fade_in = -0.1;
        assert!(validate(&bad_fade, 10.0, &[1]).is_err());
        bad_fade.segments[0].fade_in = 0.5;
        bad_fade.segments[0].fade_out = 8.0;
        bad_fade.segments[0].volume = 0.75;
        validate(&bad_fade, 10.0, &[1])?;
        let mut bad_image = model.clone();
        bad_image.graphics[0].kind = laqtah_contract::GraphicKind::Image;
        assert!(validate(&bad_image, 10.0, &[1]).is_err());
        bad_image.graphics[0].path = "logo.png".into();
        validate(&bad_image, 10.0, &[1])?;
        let mut bad_sticker = model.clone();
        bad_sticker.graphics[0].kind = laqtah_contract::GraphicKind::Sticker;
        bad_sticker.graphics[0].sticker = "  ".into();
        assert!(validate(&bad_sticker, 10.0, &[1]).is_err());
        let mut bad_caption = model.clone();
        bad_caption.captions[0].end = 6.0;
        assert!(validate(&bad_caption, 10.0, &[1]).is_err());
        Ok(())
    }

    #[test]
    fn standalone_drafts_round_trip_and_leave_the_source_clip_alone() {
        let root = std::env::temp_dir()
            .join(format!("laqtah-drafts-{}", laqtah_storage::storage::new_clip_id()));
        let video = root.join("Valorant").join("ace.mp4");
        std::fs::create_dir_all(video.parent().unwrap()).unwrap();
        std::fs::write(&video, b"video bytes").unwrap();
        Catalog::default().save(&root).unwrap();

        let mut edits = initial_for("clip-ace", 10.0, &[1]);
        edits.trim_end = 7.0;
        let draft = EditorDraft {
            draft_id: "draft-ace".into(),
            clip_id: "clip-ace".into(),
            created_at_unix: 100,
            updated_at_unix: 120,
            edits: edits.clone(),
        };
        save_draft(&root, &draft).unwrap();
        assert!(draft_path(&root, &draft.draft_id).is_file());
        assert_eq!(list_drafts(&root), vec![draft.clone()]);
        assert_eq!(load_for(&video, "clip-ace", 10.0, &[1]).trim_end, 10.0);

        let mut second = draft.clone();
        second.draft_id = "draft-ace-2".into();
        second.updated_at_unix = 140;
        save_draft(&root, &second).unwrap();
        assert_eq!(list_drafts(&root)[0].draft_id, "draft-ace-2");

        remove_draft(&root, "draft-ace-2");
        assert_eq!(list_drafts(&root), vec![draft.clone()]);
        let restored = restore_draft(&root, "draft-ace-2").expect("restore removed draft");
        assert_eq!(restored, second);
        assert_eq!(list_drafts(&root)[0].draft_id, "draft-ace-2");

        remove_drafts_for_clip(&root, "clip-ace");
        assert!(list_drafts(&root).is_empty());
        let restored = restore_draft(&root, "draft-ace").expect("restore clip draft");
        assert_eq!(restored, draft);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn standalone_draft_delete_is_recoverable_and_purge_is_permanent() {
        let root = std::env::temp_dir()
            .join(format!("laqtah-draft-trash-{}", laqtah_storage::storage::new_clip_id()));
        let video = root.join("Valorant").join("ace.mp4");
        std::fs::create_dir_all(video.parent().unwrap()).unwrap();
        std::fs::write(&video, b"video bytes").unwrap();
        Catalog::default().save(&root).unwrap();

        let mut edits = initial_for("clip-ace", 10.0, &[1]);
        edits.trim_end = 6.0;
        let draft = EditorDraft {
            draft_id: "draft-ace".into(),
            clip_id: "clip-ace".into(),
            created_at_unix: 100,
            updated_at_unix: 120,
            edits,
        };
        save_draft(&root, &draft).unwrap();

        assert_eq!(trash_draft(&root, &draft.draft_id).unwrap(), draft);
        assert!(!draft_path(&root, &draft.draft_id).exists());
        assert!(list_drafts(&root).is_empty());
        let manifests: Vec<PathBuf> = std::fs::read_dir(drafts_trash_dir(&root))
            .unwrap()
            .flatten()
            .map(|entry| entry.path().join("manifest.json"))
            .collect();
        assert_eq!(manifests.len(), 1);
        assert!(manifests[0].is_file(), "the trash entry has a JSON manifest");

        assert_eq!(restore_draft(&root, &draft.draft_id).unwrap(), draft);
        assert_eq!(list_drafts(&root), vec![draft.clone()]);
        assert!(restore_draft(&root, &draft.draft_id).is_err());

        trash_draft(&root, &draft.draft_id).unwrap();
        purge_draft(&root, &draft.draft_id).unwrap();
        assert!(restore_draft(&root, &draft.draft_id).is_err());
        let missing = trash_draft(&root, "draft-missing").expect_err("unknown draft");
        assert!(format!("{missing:#}").contains("draft-missing"));
        let _ = std::fs::remove_dir_all(root);
    }
}
