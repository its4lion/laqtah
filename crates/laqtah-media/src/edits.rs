//! Validated, persistent, undoable edits. Recordings are never modified.
//!
//! Edits live in the hidden library catalog folder (`<root>/.laqtah/edits/`) keyed by the
//! stable clip id, so they travel with the library. Older builds kept them in the app config
//! directory; those files are still read and copied into the library when saved again.
use crate::catalog::{self, Catalog};
use anyhow::{Result, bail};
use laqtah_contract::{EditModel, PreparedClip, TrackEdit};
use laqtah_storage::storage;
use std::path::{Path, PathBuf};
pub const MIN_TRIM_SECONDS: f64 = 0.03;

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
        tracks: streams
            .iter()
            .map(|&stream_index| TrackEdit { stream_index, gain_db: 0.0, muted: false })
            .collect(),
        // The default ducking layout: one microphone track under the game audio.
        duck_under_mic: false,
        duck_stream_index: streams.first().copied().unwrap_or(0),
        version: 1,
    }
}
pub fn validate(model: &EditModel, duration: f64, streams: &[u32]) -> Result<()> {
    if !model.trim_start.is_finite()
        || !model.trim_end.is_finite()
        || model.trim_start < 0.0
        || model.trim_end > duration + 0.05
        || model.duration() + 1e-9 < MIN_TRIM_SECONDS
    {
        bail!("Choose a non-empty trim inside the recording");
    }
    let mut seen = std::collections::HashSet::new();
    for track in &model.tracks {
        if !streams.contains(&track.stream_index)
            || !seen.insert(track.stream_index)
            || !track.gain_db.is_finite()
            || !(-60.0..=12.0).contains(&track.gain_db)
        {
            bail!("Invalid audio stream or gain");
        }
    }
    if seen.len() != streams.len() {
        bail!("The edit must describe every independent track");
    }
    Ok(())
}

/// Path of a clip's edits inside a library root's hidden catalog folder.
pub fn path_in(root: &Path, clip_id: &str) -> PathBuf {
    Catalog::dir(root).join("edits").join(format!("{}.json", key(clip_id)))
}

fn legacy_path(clip_id: &str) -> Result<PathBuf> {
    Ok(storage::config_dir()?.join("edits").join(format!("{}.json", key(clip_id))))
}

/// Saves the edits of a clip. `video` is the recording path, which locates the catalog root.
pub fn save(model: &EditModel, video: &Path) -> Result<()> {
    let path = if let Some(root) = catalog::catalog_root_for(video) {
        path_in(&root, &model.clip_id)
    } else {
        legacy_path(&model.clip_id)?
    };
    storage::write_json(&path, model)
}

pub fn load(clip: &PreparedClip) -> EditModel {
    let streams = clip.tracks.iter().map(|track| track.stream_index).collect::<Vec<_>>();
    load_for(Path::new(&clip.path), &clip.clip_id, clip.duration_seconds, &streams)
}

/// Reads saved edits without a prepared clip. The viewer uses the catalog's duration and
/// stream indices, so opening a clip never extracts audio or computes peaks.
pub fn load_for(video: &Path, clip_id: &str, duration: f64, streams: &[u32]) -> EditModel {
    let new_path = catalog::catalog_root_for(video).map(|root| path_in(&root, clip_id));
    let result = match new_path.as_ref() {
        Some(path) => storage::read_json::<EditModel>(path),
        None => legacy_path(clip_id).and_then(|path| storage::read_json::<EditModel>(&path)),
    };
    let model = match result {
        Ok(model) => model,
        Err(_) => {
            // Read an old config-dir edit once and migrate it into the library catalog.
            let legacy =
                legacy_path(clip_id).and_then(|path| storage::read_json::<EditModel>(&path));
            match legacy {
                Ok(model) => {
                    if let Some(path) = new_path.as_ref()
                        && model.clip_id == clip_id
                    {
                        let _ = storage::write_json(path, &model);
                    }
                    model
                }
                Err(_) => return initial_for(clip_id, duration, streams),
            }
        }
    };
    if model.clip_id == clip_id && model.trim_end <= duration + 0.05 {
        let mut model = model;
        model.trim_end = model.trim_end.min(duration);
        if validate(&model, duration, streams).is_ok() {
            return model;
        }
    }
    initial_for(clip_id, duration, streams)
}

/// Removes a clip's edits from both the library catalog and the legacy config location.
pub fn remove(root: &Path, clip_id: &str) {
    let path = path_in(root, clip_id);
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    if let Ok(legacy) = legacy_path(clip_id)
        && legacy.exists()
    {
        let _ = std::fs::remove_file(legacy);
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
                peaks: Vec::new(),
                peaks_per_second: 100.0,
                duration_seconds: 10.0,
                source_kind: None,
            }],
        };
        let mut model = initial(&clip);
        model.trim_start = 1.25;
        model.trim_end = 4.5;
        model.tracks[0].gain_db = -3.0;
        save(&model, &video).expect("save edits");
        assert!(path_in(&root, "clip-ace").is_file(), "edits live under .laqtah/edits");
        assert_eq!(load(&clip), model);
        remove(&root, "clip-ace");
        assert!(!path_in(&root, "clip-ace").exists());
        let _ = std::fs::remove_dir_all(root);
    }
}
