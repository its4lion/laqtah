//! Validated, persistent, undoable edits. Recordings are never modified.
use anyhow::{Result, bail};
use laqtah_contract::{EditModel, PreparedClip, TrackEdit};
use laqtah_storage::storage;
pub const MIN_TRIM_SECONDS: f64 = 0.03;

pub fn initial(clip: &PreparedClip) -> EditModel {
    EditModel {
        clip_id: clip.clip_id.clone(),
        trim_start: 0.0,
        trim_end: clip.duration_seconds,
        tracks: clip
            .tracks
            .iter()
            .map(|t| TrackEdit { stream_index: t.stream_index, gain_db: 0.0, muted: false })
            .collect(),
        // The default ducking layout: one microphone track under the game audio.
        duck_under_mic: false,
        duck_stream_index: clip.tracks.first().map(|track| track.stream_index).unwrap_or(0),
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
pub fn save(model: &EditModel) -> Result<()> {
    storage::write_json(
        &storage::config_dir()?.join("edits").join(format!("{}.json", key(&model.clip_id))),
        model,
    )
}
pub fn load(clip: &PreparedClip) -> EditModel {
    let result = storage::config_dir().and_then(|p| {
        storage::read_json::<EditModel>(
            &p.join("edits").join(format!("{}.json", key(&clip.clip_id))),
        )
    });
    if let Ok(mut model) = result
        && model.clip_id == clip.clip_id
        && model.trim_end <= clip.duration_seconds + 0.05
    {
        model.trim_end = model.trim_end.min(clip.duration_seconds);
        let streams = clip.tracks.iter().map(|track| track.stream_index).collect::<Vec<_>>();
        if validate(&model, clip.duration_seconds, &streams).is_ok() {
            return model;
        }
    }
    initial(clip)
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
