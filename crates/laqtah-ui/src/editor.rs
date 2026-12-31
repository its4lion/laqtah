//! Editor state and operations: a non-destructive timeline of kept spans, text overlays and
//! per-track audio edits. Rendering lives in `editor_view`.

use crate::bridge::Action;
use crate::state::{Connection, Notice, State, View, clip_title};
use laqtah_contract::{
    AudioClip, AudioKeyframe, CaptionCue, CaptionStyle, ClipSummary, ColourAdjust, EditModel,
    EditSegment, ExportDestination, ExportFormat, ExportFps, ExportOptions, ExportPreset,
    ExportResolution, FrameAspect, GraphicKind, GraphicOverlay, PreparedClip, PreparedTrack,
    ShapeKind, TextFont, TextKeyframe, TextOverlay, TrackEdit, TransitionKind, VideoTransform,
};
use laqtah_media::edits::MIN_TRIM_SECONDS;
use laqtah_storage::editor_layout::{
    DEFAULT_ASSETS_WIDTH, DEFAULT_INSPECTOR_WIDTH, DEFAULT_TIMELINE_HEIGHT, EditorLayoutPreferences,
};
use std::collections::HashMap;
use std::path::Path;

const MIN_TIMELINE_HEIGHT: f32 = 220.0;
const MAX_TIMELINE_FRACTION: f32 = 0.58;
const AUTO_TIMELINE_PAD: f32 = 28.0;
/// Always leave a visible trailing drop-space after the edited content. It is workspace only:
/// playback and export stop at `editor_duration()`.
const WORKSPACE_TAIL_MIN: f64 = 3.0;
const WORKSPACE_TAIL_FRACTION: f64 = 0.25;
const WORKSPACE_TAIL_MAX: f64 = 12.0;
pub(crate) const MIN_TIMELINE_ZOOM: f32 = 1.0;
pub(crate) const MAX_TIMELINE_ZOOM: f32 = 16.0;
/// One overlay row: lane height plus the gap used by the timeline.
pub const OVERLAY_LAYER_STEP: f32 = 42.0;

/// Tabs of the editor's left asset panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorTab {
    Media,
    Text,
    Graphics,
    Captions,
}

/// What is selected on the editor timeline or picture.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum EditorSelection {
    #[default]
    None,
    Segment(usize),
    Text(String),
    Graphic(String),
    Caption(String),
    /// A detached audio clip on the timeline.
    AudioClip(String),
    /// An empty gap before the indexed kept span.
    Gap(usize),
}

/// Side-rail tabs shown in the right inspector. Every selection starts on General.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InspectorTab {
    #[default]
    General,
    Content,
    Style,
    Transform,
    Audio,
    Playback,
    Motion,
    Timing,
}

impl InspectorTab {
    pub fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Content => "Content",
            Self::Style => "Style",
            Self::Transform => "Transform",
            Self::Audio => "Audio",
            Self::Playback => "Playback",
            Self::Motion => "Motion",
            Self::Timing => "Timing",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Content => "content",
            Self::Style => "style",
            Self::Transform => "transform",
            Self::Audio => "audio",
            Self::Playback => "playback",
            Self::Motion => "motion",
            Self::Timing => "timing",
        }
    }
}

/// Which part of an audio clip a pointer gesture is changing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioDragEdge {
    Move,
    Start,
    End,
}

#[derive(Debug, Clone)]
pub struct AudioDrag {
    pub id: String,
    pub edge: AudioDragEdge,
}

/// A library clip being dragged from the media panel onto the timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct TimelineClipDrag {
    pub clip_id: String,
    pub duration: f64,
    pub title: String,
}

/// Right-click menu opened over a timeline video segment.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EditorContextMenu {
    pub x: f32,
    pub y: f32,
    pub segment: usize,
}

/// Snap positions used by preview move/resize gestures: edges, thirds and centre.
pub const SNAP_GUIDES: [f32; 5] = [0.0, 1.0 / 3.0, 0.5, 2.0 / 3.0, 1.0];
const SNAP_THRESHOLD: f32 = 0.012;

/// Preset style for a newly added text overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextPreset {
    Title,
    Subtitle,
    Caption,
}

impl TextPreset {
    pub fn label(self) -> &'static str {
        match self {
            TextPreset::Title => "Title",
            TextPreset::Subtitle => "Subtitle",
            TextPreset::Caption => "Caption",
        }
    }

    pub fn sample(self) -> &'static str {
        match self {
            TextPreset::Title => "Title",
            TextPreset::Subtitle => "Subtitle",
            TextPreset::Caption => "Caption",
        }
    }

    pub fn font(self) -> TextFont {
        match self {
            TextPreset::Title | TextPreset::Subtitle => TextFont::Sans,
            TextPreset::Caption => TextFont::Mono,
        }
    }

    pub fn weight(self) -> u32 {
        match self {
            TextPreset::Title => 800,
            TextPreset::Subtitle => 650,
            TextPreset::Caption => 500,
        }
    }

    pub fn size(self) -> f32 {
        match self {
            TextPreset::Title => 0.11,
            TextPreset::Subtitle => 0.075,
            TextPreset::Caption => 0.05,
        }
    }

    pub fn y(self) -> f32 {
        match self {
            TextPreset::Caption => 0.86,
            _ => 0.72,
        }
    }
}

/// One of the editor's three dock dividers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorResize {
    Assets,
    Inspector,
    Timeline,
}

/// Running editor state for the open clip. Persisted edits live in `State::edits`.
#[derive(Debug, Clone)]
pub struct EditorState {
    pub tab: EditorTab,
    pub selection: EditorSelection,
    /// The active right-inspector side tab. Falls back to General when a selection lacks it.
    pub inspector_tab: InspectorTab,
    pub assets_open: bool,
    pub export_open: bool,
    pub export_preset: ExportPreset,
    pub export_format: ExportFormat,
    pub export_resolution: ExportResolution,
    pub export_fps: ExportFps,
    pub export_quality: u8,
    pub export_destination: ExportDestination,
    pub export_max_mb: u32,
    pub text_edit: rune::TextEdit,
    pub caption_edit: rune::TextEdit,
    pub media_search: rune::TextEdit,
    /// Graphics sticker browser state.
    pub sticker_category: usize,
    pub sticker_search: rune::TextEdit,
    /// Last text style chosen, used by the toolbar's Add text button.
    pub last_text_style: usize,
    /// External clip path waiting for the controller to prepare it.
    pub pending_external: Option<String>,
    /// Timeline playhead when no decoded preview is attached (headless tests and renders).
    pub playhead_fallback: f64,
    /// Fixed timeline view length. Trimming keeps this scale so the shortened clip leaves
    /// visible empty space until Fit is pressed; zero fits to the edited content.
    pub timeline_view: f64,
    /// Horizontal timeline magnification: `1.0` fits the whole edit to the viewport.
    pub timeline_zoom: f32,
    /// Horizontal scroll offset reported by the timeline viewport, in points.
    pub timeline_scroll_x: f32,
    /// Maximum horizontal scroll for the current zoom and viewport.
    pub timeline_scroll_max: f32,
    /// Width of the timeline scroll viewport in points, reported by layout.
    pub timeline_scroll_viewport_w: f32,
    /// User-resizable editor panel sizes. These persist in `config.toml` but never belong
    /// to the clip's undo history.
    pub assets_w: f32,
    pub inspector_w: f32,
    pub timeline_h: f32,
    /// Divider currently being dragged, for the active highlight.
    pub layout_drag: Option<EditorResize>,
    /// Panel sizes captured when the current divider drag began.
    layout_origin: Option<(f32, f32, f32)>,
    /// Timeline preference before the drag, so cancel restores auto-fit.
    layout_raw_timeline: f32,
    /// Timeline view captured when a clip move began; the view grows to keep the dragged
    /// clip visible and returns to this scale when the pointer comes back.
    drag_view: f64,
    /// Segment edge being dragged right now: `(index, is_start)`.
    pub drag_segment: Option<(usize, bool)>,
    /// Clip being moved along the timeline with its body.
    pub drag_clip: Option<usize>,
    /// Detached audio clip being moved or trimmed on the timeline.
    pub drag_audio: Option<AudioDrag>,
    /// The latest overlay move candidate overlapped a clip on its destination layer.
    pub overlay_drag_invalid: bool,
    /// Timeline second currently snapped to while moving a clip, for the snap guide line.
    pub snap_time: Option<f64>,
    /// Normalized preview guide lines currently snapped while moving or resizing.
    pub snap_x: Option<f32>,
    pub snap_y: Option<f32>,
    /// Open in-window right-click menu over a video segment.
    pub context_menu: Option<EditorContextMenu>,
    /// Timeline insertion second currently previewed for a dragged media-panel clip.
    pub clip_drop_time: Option<f64>,
    /// Playhead to restore after a trim preview gesture.
    drag_playhead: Option<f64>,
    /// Prepared media of extra library clips referenced by this edit.
    pub extra_sources: HashMap<String, PreparedClip>,
    /// Edit model captured when a drag gesture starts; committed to undo history on release.
    pub(crate) drag_origin: Option<EditModel>,
}

impl Default for EditorState {
    fn default() -> Self {
        Self {
            tab: EditorTab::Media,
            selection: EditorSelection::None,
            inspector_tab: InspectorTab::General,
            assets_open: true,
            export_open: false,
            export_preset: ExportPreset::Exact,
            export_format: ExportFormat::Mp4,
            export_resolution: ExportResolution::Source,
            export_fps: ExportFps::Source,
            export_quality: 70,
            export_destination: ExportDestination::Library,
            export_max_mb: 20,
            text_edit: rune::TextEdit::new(""),
            caption_edit: rune::TextEdit::new(""),
            media_search: rune::TextEdit::new(""),
            sticker_category: 0,
            sticker_search: rune::TextEdit::new(""),
            last_text_style: 0,
            pending_external: None,
            playhead_fallback: 0.0,
            timeline_view: 0.0,
            timeline_zoom: 1.0,
            timeline_scroll_x: 0.0,
            timeline_scroll_max: 0.0,
            timeline_scroll_viewport_w: 0.0,
            assets_w: DEFAULT_ASSETS_WIDTH,
            inspector_w: DEFAULT_INSPECTOR_WIDTH,
            timeline_h: DEFAULT_TIMELINE_HEIGHT,
            layout_drag: None,
            layout_origin: None,
            layout_raw_timeline: 0.0,
            drag_view: 0.0,
            drag_segment: None,
            drag_clip: None,
            drag_audio: None,
            overlay_drag_invalid: false,
            snap_time: None,
            snap_x: None,
            snap_y: None,
            context_menu: None,
            clip_drop_time: None,
            drag_playhead: None,
            extra_sources: HashMap::new(),
            drag_origin: None,
        }
    }
}

impl EditorState {
    pub fn reset_for_clip(&mut self) {
        self.tab = EditorTab::Media;
        self.selection = EditorSelection::None;
        self.inspector_tab = InspectorTab::General;
        self.assets_open = true;
        self.export_open = false;
        self.export_format = ExportFormat::Mp4;
        self.export_resolution = ExportResolution::Source;
        self.export_fps = ExportFps::Source;
        self.export_quality = 70;
        self.text_edit = rune::TextEdit::new("");
        self.caption_edit = rune::TextEdit::new("");
        self.media_search = rune::TextEdit::new("");
        self.sticker_category = 0;
        self.sticker_search = rune::TextEdit::new("");
        self.last_text_style = 0;
        self.pending_external = None;
        self.playhead_fallback = 0.0;
        self.timeline_view = 0.0;
        self.timeline_zoom = 1.0;
        self.timeline_scroll_x = 0.0;
        self.timeline_scroll_max = 0.0;
        self.timeline_scroll_viewport_w = 0.0;
        // Panel sizes survive switching clips; only the gesture state resets.
        self.layout_drag = None;
        self.layout_origin = None;
        self.layout_raw_timeline = 0.0;
        self.drag_view = 0.0;
        self.drag_segment = None;
        self.drag_clip = None;
        self.drag_audio = None;
        self.overlay_drag_invalid = false;
        self.snap_time = None;
        self.snap_x = None;
        self.snap_y = None;
        self.context_menu = None;
        self.clip_drop_time = None;
        self.drag_playhead = None;
        self.extra_sources.clear();
        self.drag_origin = None;
    }
}

fn ensure_segments(edits: &mut EditModel) {
    if edits.segments.is_empty() {
        edits.segments = vec![EditSegment::new(edits.trim_start, edits.trim_end)];
    }
}

/// Occupied video intervals (`start..end`) in timeline order.
fn span_intervals(edits: &EditModel) -> Vec<(f64, f64)> {
    let mut cursor = 0.0;
    let mut intervals = Vec::new();
    for span in edits.spans() {
        cursor += span.gap_before.max(0.0);
        let length = span.length();
        if length > 1e-9 {
            intervals.push((cursor, cursor + length));
        }
        cursor += length;
    }
    intervals
}

fn clean_drop_time(value: f64) -> f64 {
    if !value.is_finite() || value <= 1e-9 { 0.0 } else { (value * 1000.0).round() / 1000.0 }
}

/// Resolves a clip drop to a free timeline start. Occupied space never splits a clip: the
/// placement snaps to the nearest free edge (usually the end of the clip under the pointer).
fn free_drop_start(intervals: &[(f64, f64)], duration: f64, raw: f64, snap: f64) -> f64 {
    let duration = if duration.is_finite() { duration.max(0.0) } else { 0.0 };
    let raw = if raw.is_finite() { raw.max(0.0) } else { 0.0 };
    let overlaps = |start: f64| {
        start < -1e-9
            || intervals.iter().any(|&(a, b)| start < b - 1e-6 && start + duration > a + 1e-6)
    };
    if !overlaps(raw) {
        let mut best = raw;
        if snap > 1e-9 && duration > 1e-9 {
            let mut best_dist = snap + 1e-9;
            let consider = |candidate: f64, best: &mut f64, best_dist: &mut f64| {
                if candidate >= -1e-9 && !overlaps(candidate.max(0.0)) {
                    let distance = (candidate - raw).abs();
                    if distance <= *best_dist {
                        *best_dist = distance;
                        *best = candidate.max(0.0);
                    }
                }
            };
            consider(0.0, &mut best, &mut best_dist);
            for &(a, b) in intervals {
                consider(a, &mut best, &mut best_dist);
                consider(b, &mut best, &mut best_dist);
                consider(a - duration, &mut best, &mut best_dist);
            }
            for &(a, _) in intervals {
                if ((raw + duration) - a).abs() <= snap {
                    consider(a - duration, &mut best, &mut best_dist);
                }
            }
        }
        return clean_drop_time(best);
    }
    let end_all = intervals.iter().map(|&(_, b)| b).fold(0.0_f64, f64::max);
    let mut candidates = vec![0.0, end_all];
    for &(a, b) in intervals {
        candidates.push(b);
        if a - duration >= 0.0 {
            candidates.push(a - duration);
        }
    }
    let mut best: Option<(f64, f64)> = None;
    for candidate in candidates {
        if candidate < -1e-9 || overlaps(candidate) {
            continue;
        }
        let candidate = candidate.max(0.0);
        let distance = (candidate - raw).abs();
        if best.is_none_or(|(old, _)| distance < old - 1e-9) {
            best = Some((distance, candidate));
        }
    }
    clean_drop_time(best.map_or(end_all, |(_, candidate)| candidate))
}

/// Inserts `segment` into free timeline video space at `at`, keeping every existing span at
/// its current time. If `at` is `None`, appends flush at the end. Returns `(index, start)`.
fn insert_span_at(edits: &mut EditModel, segment: EditSegment, at: Option<f64>) -> (usize, f64) {
    ensure_segments(edits);
    let length = segment.length();
    let intervals = span_intervals(edits);
    let video_end = intervals.iter().map(|&(_, b)| b).fold(0.0_f64, f64::max);
    let Some(raw) = at.filter(|time| time.is_finite()) else {
        let index = edits.segments.len();
        let mut appended = segment;
        appended.gap_before = 0.0;
        edits.segments.push(appended);
        return (index, video_end);
    };
    let start = if raw <= 0.0 { 0.0 } else { free_drop_start(&intervals, length, raw, 0.0) };
    if start >= video_end - 1e-9 {
        let index = edits.segments.len();
        let mut appended = segment;
        appended.gap_before = (start - video_end).max(0.0);
        edits.segments.push(appended);
        return (index, start);
    }
    let mut cursor = 0.0;
    for index in 0..edits.segments.len() {
        let gap = edits.segments[index].gap_before.max(0.0);
        let content_start = cursor + gap;
        if start + length <= content_start + 1e-6 && start >= cursor - 1e-9 {
            let before = (start - cursor).max(0.0);
            let after = (content_start - (start + length)).max(0.0);
            let mut incoming = segment;
            incoming.gap_before = before;
            edits.segments[index].gap_before = after;
            edits.segments.insert(index, incoming);
            return (index, start);
        }
        cursor = content_start + edits.segments[index].length();
    }
    let index = edits.segments.len();
    let mut appended = segment;
    appended.gap_before = (start - video_end).max(0.0);
    edits.segments.push(appended);
    (index, start)
}

/// Slices `[local_start, local_end)` out of a detached clip into a new clip at `timeline_start`.
fn slice_audio_clip(
    clip: &AudioClip,
    local_start: f64,
    local_end: f64,
    timeline_start: f64,
    id: String,
) -> Option<AudioClip> {
    let duration = clip.duration();
    let start = local_start.clamp(0.0, duration);
    let end = local_end.clamp(0.0, duration);
    if end - start <= 1e-4 {
        return None;
    }
    let speed = if clip.speed.is_finite() && clip.speed > 0.0 { clip.speed } else { 1.0 };
    let (source_start, source_end) = if clip.reverse {
        (
            (clip.source_end - end * speed).max(clip.source_start),
            (clip.source_end - start * speed).min(clip.source_end),
        )
    } else {
        (
            (clip.source_start + start * speed).min(clip.source_end),
            (clip.source_start + end * speed).min(clip.source_end),
        )
    };
    let mut out = AudioClip::new(
        id,
        clip.source,
        clip.stream_index,
        timeline_start,
        source_start,
        source_end,
        speed,
        clip.reverse,
    );
    out.end = timeline_start + (end - start);
    out.volume = clip.volume;
    out.transition_fade_in = 0.0;
    out.transition_fade_out = 0.0;
    Some(out)
}

/// Splits a detached clip at a timeline second, placing the right half at `right_start`.
fn split_audio_clip_at(
    clip: &AudioClip,
    at: f64,
    right_start: f64,
    right_id: String,
) -> Option<(AudioClip, AudioClip)> {
    let split = (at - clip.start).clamp(0.0, clip.duration());
    if split <= 1e-4 || clip.duration() - split <= 1e-4 {
        return None;
    }
    let mut left = slice_audio_clip(clip, 0.0, split, clip.start, clip.id.clone())?;
    left.fade_in = clip.fade_in;
    left.fade_out = 0.0;
    left.transition_fade_in = clip.transition_fade_in;
    left.transition_fade_out = 0.0;
    let mut right = slice_audio_clip(clip, split, clip.duration(), right_start, right_id)?;
    right.fade_in = 0.0;
    right.fade_out = clip.fade_out;
    right.transition_fade_in = 0.0;
    right.transition_fade_out = clip.transition_fade_out;
    Some((left, right))
}

/// Splits or shifts detached audio clips for content inserted at `at` with `length`.
fn ripple_insert_audio_clips(edits: &mut EditModel, at: f64, length: f64) {
    if !edits.audio_detached {
        return;
    }
    let clips = std::mem::take(&mut edits.audio_clips);
    let mut next = Vec::with_capacity(clips.len() + 1);
    for clip in clips {
        if clip.end <= at + 1e-6 {
            next.push(clip);
        } else if clip.start >= at - 1e-6 {
            let mut moved = clip;
            moved.start += length;
            moved.end += length;
            next.push(moved);
        } else if let Some((left, right)) = split_audio_clip_at(
            &clip,
            at,
            at + length,
            format!("audio-{}", laqtah_storage::storage::new_clip_id()),
        ) {
            next.push(left);
            next.push(right);
        } else {
            next.push(clip);
        }
    }
    edits.audio_clips = next;
}

/// Cuts `[cut_start, cut_end)` from detached audio clips and ripples later clips left.
fn ripple_cut_audio_clips(edits: &mut EditModel, cut_start: f64, cut_end: f64) {
    if !edits.audio_detached {
        return;
    }
    let removed = (cut_end - cut_start).max(0.0);
    if removed <= 1e-9 {
        return;
    }
    let clips = std::mem::take(&mut edits.audio_clips);
    let mut next = Vec::with_capacity(clips.len());
    for clip in clips {
        if clip.end <= cut_start + 1e-6 {
            next.push(clip);
        } else if clip.start >= cut_end - 1e-6 {
            let mut moved = clip;
            moved.start -= removed;
            moved.end -= removed;
            next.push(moved);
        } else {
            let keeps_left = clip.start < cut_start - 1e-6;
            let keeps_right = clip.end > cut_end + 1e-6;
            if keeps_left
                && let Some(mut left) = slice_audio_clip(
                    &clip,
                    0.0,
                    cut_start - clip.start,
                    clip.start,
                    clip.id.clone(),
                )
            {
                left.fade_in = clip.fade_in;
                left.fade_out = if keeps_right { 0.0 } else { clip.fade_out };
                left.transition_fade_in = clip.transition_fade_in;
                left.transition_fade_out = if keeps_right { 0.0 } else { clip.transition_fade_out };
                next.push(left);
            }
            if keeps_right {
                let start_local = (cut_end - clip.start).clamp(0.0, clip.duration());
                let id = if keeps_left {
                    format!("audio-{}", laqtah_storage::storage::new_clip_id())
                } else {
                    clip.id.clone()
                };
                if let Some(mut right) =
                    slice_audio_clip(&clip, start_local, clip.duration(), cut_start, id)
                {
                    right.fade_in = if keeps_left { 0.0 } else { clip.fade_in };
                    right.fade_out = clip.fade_out;
                    right.transition_fade_in =
                        if keeps_left { 0.0 } else { clip.transition_fade_in };
                    right.transition_fade_out = clip.transition_fade_out;
                    next.push(right);
                }
            }
        }
    }
    edits.audio_clips = next;
}

/// Ripples overlays, markers and detached audio clips right of an inserted span.
fn ripple_after_insert(edits: &mut EditModel, at: f64, length: f64) {
    for text in &mut edits.texts {
        if text.start >= at - 1e-6 {
            text.start += length;
            text.end += length;
        }
    }
    for graphic in &mut edits.graphics {
        if graphic.start >= at - 1e-6 {
            graphic.start += length;
            graphic.end += length;
        }
    }
    for cue in &mut edits.captions {
        if cue.start >= at - 1e-6 {
            cue.start += length;
            cue.end += length;
        }
    }
    for marker in &mut edits.markers {
        if *marker >= at - 1e-6 {
            *marker += length;
        }
    }
    ripple_insert_audio_clips(edits, at, length);
}

fn sanitize_transform(transform: &mut VideoTransform) {
    transform.scale =
        if transform.scale.is_finite() { transform.scale.clamp(0.1, 8.0) } else { 1.0 };
    transform.offset_x =
        if transform.offset_x.is_finite() { transform.offset_x.clamp(-0.5, 0.5) } else { 0.0 };
    transform.offset_y =
        if transform.offset_y.is_finite() { transform.offset_y.clamp(-0.5, 0.5) } else { 0.0 };
    transform.rotation =
        if transform.rotation.is_finite() { normalize_degrees(transform.rotation) } else { 0.0 };
}

fn normalize_degrees(degrees: f32) -> f32 {
    let wrapped = (degrees + 180.0).rem_euclid(360.0) - 180.0;
    if wrapped == -0.0 { 0.0 } else { wrapped }
}

fn nearest_guide(value: f32) -> Option<f32> {
    SNAP_GUIDES.iter().copied().find(|guide| (guide - value).abs() <= SNAP_THRESHOLD)
}

fn snap_axis(value: f32, min: f32, max: f32) -> (f32, Option<f32>) {
    let clamped = value.clamp(min, max);
    if let Some(guide) = SNAP_GUIDES
        .iter()
        .copied()
        .find(|guide| (min..=max).contains(guide) && (*guide - clamped).abs() <= SNAP_THRESHOLD)
    {
        (guide, Some(guide))
    } else {
        (clamped, None)
    }
}

/// Snaps the moving edge (`fixed + sign * size`) to a guide and returns the adjusted size.
fn snap_edge_to_guide(
    fixed: f32,
    sign: f32,
    size: f32,
    min_size: f32,
    max_size: f32,
) -> (f32, Option<f32>) {
    let edge = fixed + sign * size;
    if let Some(guide) = nearest_guide(edge) {
        let candidate = sign * (guide - fixed);
        if candidate.is_finite() && (min_size..=max_size).contains(&candidate) {
            let actual_edge = fixed + sign * candidate;
            if (actual_edge - guide).abs() <= 1e-4 {
                return (candidate, Some(guide));
            }
        }
    }
    (size, None)
}

/// Text colours offered by the inspector.
pub const TEXT_SWATCHES: [&str; 6] =
    ["#ffffff", "#ff7a45", "#ffd166", "#5fd0b6", "#b09cff", "#7cc4ff"];

/// Colour choices for shapes and stickers.
pub const GRAPHIC_SWATCHES: [&str; 6] =
    ["#ff7a45", "#ffd166", "#5fd0b6", "#b09cff", "#7cc4ff", "#ffffff"];

/// A preset style for a newly added text overlay.
#[derive(Debug, Clone, Copy)]
pub struct TextStylePreset {
    pub name: &'static str,
    pub sample: &'static str,
    pub font: TextFont,
    pub weight: u32,
    pub size: f32,
    pub y: f32,
    pub color: &'static str,
    pub outline: bool,
}

/// Text presets shown as visual cards in the Text tab. The first three mirror the
/// original Title/Subtitle/Caption quick presets used by the toolbar and shortcuts.
pub const TEXT_STYLES: [TextStylePreset; 10] = [
    TextStylePreset {
        name: "Bold impact",
        sample: "GG WP",
        font: TextFont::Sans,
        weight: 800,
        size: 0.11,
        y: 0.72,
        color: "#ffffff",
        outline: true,
    },
    TextStylePreset {
        name: "Subtitle",
        sample: "A Short Hike",
        font: TextFont::Sans,
        weight: 650,
        size: 0.075,
        y: 0.82,
        color: "#ffffff",
        outline: true,
    },
    TextStylePreset {
        name: "Caption",
        sample: "Caption",
        font: TextFont::Mono,
        weight: 500,
        size: 0.055,
        y: 0.86,
        color: "#ffffff",
        outline: true,
    },
    TextStylePreset {
        name: "Clean",
        sample: "Clean title",
        font: TextFont::Sans,
        weight: 600,
        size: 0.085,
        y: 0.76,
        color: "#f2f3f5",
        outline: false,
    },
    TextStylePreset {
        name: "Lower third",
        sample: "Player One",
        font: TextFont::Sans,
        weight: 700,
        size: 0.055,
        y: 0.88,
        color: "#ffd166",
        outline: true,
    },
    TextStylePreset {
        name: "Highlight",
        sample: "Highlight",
        font: TextFont::Sans,
        weight: 700,
        size: 0.065,
        y: 0.82,
        color: "#ffd166",
        outline: true,
    },
    TextStylePreset {
        name: "Cinema",
        sample: "A Short Hike",
        font: TextFont::Serif,
        weight: 600,
        size: 0.08,
        y: 0.78,
        color: "#f6e9e1",
        outline: true,
    },
    TextStylePreset {
        name: "Tag",
        sample: "CLIP 01",
        font: TextFont::Mono,
        weight: 700,
        size: 0.06,
        y: 0.16,
        color: "#5fd0b6",
        outline: true,
    },
    TextStylePreset {
        name: "Retro",
        sample: "PLAYER 1",
        font: TextFont::Mono,
        weight: 700,
        size: 0.09,
        y: 0.72,
        color: "#ffd166",
        outline: true,
    },
    TextStylePreset {
        name: "Neon",
        sample: "NICE SHOT",
        font: TextFont::Sans,
        weight: 800,
        size: 0.1,
        y: 0.5,
        color: "#7cc4ff",
        outline: true,
    },
];

/// Preset colour looks offered by the Clip tab.
#[derive(Debug, Clone, Copy)]
pub struct ColourPreset {
    pub name: &'static str,
    pub adjust: ColourAdjust,
}

pub const COLOUR_PRESETS: [ColourPreset; 10] = [
    ColourPreset {
        name: "Original",
        adjust: ColourAdjust { brightness: 0.0, contrast: 0.0, saturation: 1.0 },
    },
    ColourPreset {
        name: "Clean",
        adjust: ColourAdjust { brightness: 0.02, contrast: 0.08, saturation: 1.04 },
    },
    ColourPreset {
        name: "Punchy",
        adjust: ColourAdjust { brightness: 0.03, contrast: 0.22, saturation: 1.3 },
    },
    ColourPreset {
        name: "Warm",
        adjust: ColourAdjust { brightness: 0.05, contrast: 0.08, saturation: 1.12 },
    },
    ColourPreset {
        name: "Cool",
        adjust: ColourAdjust { brightness: 0.0, contrast: 0.1, saturation: 0.94 },
    },
    ColourPreset {
        name: "Faded",
        adjust: ColourAdjust { brightness: 0.08, contrast: -0.16, saturation: 0.78 },
    },
    ColourPreset {
        name: "Mono",
        adjust: ColourAdjust { brightness: 0.02, contrast: 0.16, saturation: 0.0 },
    },
    ColourPreset {
        name: "Vivid",
        adjust: ColourAdjust { brightness: 0.0, contrast: 0.16, saturation: 1.55 },
    },
    ColourPreset {
        name: "Night",
        adjust: ColourAdjust { brightness: -0.08, contrast: 0.12, saturation: 0.86 },
    },
    ColourPreset {
        name: "Soft",
        adjust: ColourAdjust { brightness: 0.06, contrast: -0.08, saturation: 1.06 },
    },
];

/// A grouped sticker library for the Graphics tab.
#[derive(Debug, Clone, Copy)]
pub struct StickerGroup {
    pub name: &'static str,
    pub glyphs: &'static [&'static str],
}

pub const STICKER_GROUPS: [StickerGroup; 5] = [
    StickerGroup {
        name: "Popular",
        glyphs: &["★", "♥", "✔", "✖", "⚡", "☺", "▲", "●", "♛", "☠", "☀", "☁"],
    },
    StickerGroup {
        name: "Arrows",
        glyphs: &["→", "←", "↑", "↓", "↔", "↕", "➜", "➤", "↗", "↘", "↖", "↙"],
    },
    StickerGroup {
        name: "Shapes",
        glyphs: &["■", "□", "▪", "△", "▼", "▽", "◆", "◇", "○", "◢", "◣", "◤"],
    },
    StickerGroup {
        name: "Marks",
        glyphs: &["✓", "✗", "✘", "☑", "☒", "✦", "✧", "❖", "❂", "✪", "✫", "✭"],
    },
    StickerGroup {
        name: "Symbols",
        glyphs: &["♠", "♣", "♦", "♪", "♫", "☂", "☃", "☮", "☯", "♢", "♡", "❥"],
    },
];

/// Symbols offered as quick stickers in the graphic inspector.
pub const STICKERS: [&str; 8] = ["★", "♥", "✔", "✖", "⚡", "☺", "▲", "●"];

/// Makes a loaded edit model editable on the timeline: legacy v1 trim models gain their single
/// kept span; invalid text/segment references are left to validation when exporting.
pub fn prepare_loaded_edits(edits: &mut EditModel, duration: f64) {
    let duration = duration.max(MIN_TRIM_SECONDS);
    if edits.segments.is_empty() {
        let start = edits.trim_start.clamp(0.0, (duration - MIN_TRIM_SECONDS).max(0.0));
        let end = edits.trim_end.clamp(start + MIN_TRIM_SECONDS, duration);
        edits.segments =
            vec![EditSegment::new(start, end.max(start + MIN_TRIM_SECONDS).min(duration))];
        edits.sync_trim_bounds();
    }
    // Keep legacy trim bounds aligned with the authoritative spans.
    edits.sync_trim_bounds();
    if !edits.audio_clips.is_empty() {
        edits.audio_detached = true;
    }
    // Legacy values from the removed Clip settings page are dropped consistently for preview,
    // viewer playback and export.
    edits.settings.fade_in = 0.0;
    edits.settings.fade_out = 0.0;
    edits.settings.colour = ColourAdjust::default();
    for track in &mut edits.tracks {
        track.volume = if track.volume.is_finite() { track.volume.clamp(0.0, 2.0) } else { 1.0 };
        sanitize_track_keys(track);
    }
    normalize_overlay_layers(edits);
    compact_overlay_layers(edits);
}

#[derive(Clone, Copy)]
enum OverlayRef {
    Text(usize),
    Graphic(usize),
    Caption(usize),
}

/// Excludes the edge-touch case so clips can sit directly next to each other on a layer.
pub fn overlay_ranges_overlap(a_start: f64, a_end: f64, b_start: f64, b_end: f64) -> bool {
    a_start < b_end - 1e-6 && a_end > b_start + 1e-6
}

fn overlay_layer_busy(
    edits: &EditModel,
    layer: u16,
    start: f64,
    end: f64,
    ignore_id: Option<&str>,
) -> bool {
    let overlaps = |other_start: f64, other_end: f64, other_id: &str| {
        ignore_id != Some(other_id) && overlay_ranges_overlap(start, end, other_start, other_end)
    };
    edits.texts.iter().any(|text| text.layer == layer && overlaps(text.start, text.end, &text.id))
        || edits.graphics.iter().any(|graphic| {
            graphic.layer == layer && overlaps(graphic.start, graphic.end, &graphic.id)
        })
        || edits
            .captions
            .iter()
            .any(|cue| cue.layer == layer && overlaps(cue.start, cue.end, &cue.id))
}

/// First free overlay layer for a new clip, or the next layer below when all are occupied.
pub fn next_free_overlay_layer(
    edits: &EditModel,
    start: f64,
    end: f64,
    ignore_id: Option<&str>,
) -> u16 {
    let mut layer = 0_u16;
    loop {
        if layer == u16::MAX || !overlay_layer_busy(edits, layer, start, end, ignore_id) {
            return layer;
        }
        layer += 1;
    }
}

fn max_overlay_layer(edits: &EditModel) -> u16 {
    edits
        .texts
        .iter()
        .map(|text| text.layer)
        .chain(edits.graphics.iter().map(|graphic| graphic.layer))
        .chain(edits.captions.iter().map(|cue| cue.layer))
        .max()
        .unwrap_or(0)
}

/// Neighbours on one layer limit an edge trim so clips on the same row never overlap.
pub fn overlay_layer_limits(
    edits: &EditModel,
    layer: u16,
    id: &str,
    start: f64,
    end: f64,
) -> (f64, f64) {
    let mut previous_end = 0.0_f64;
    let mut next_start = f64::INFINITY;
    let items = edits
        .texts
        .iter()
        .map(|item| (item.start, item.end, item.layer, item.id.as_str()))
        .chain(
            edits.graphics.iter().map(|item| (item.start, item.end, item.layer, item.id.as_str())),
        )
        .chain(
            edits.captions.iter().map(|item| (item.start, item.end, item.layer, item.id.as_str())),
        );
    for (item_start, item_end, item_layer, item_id) in items {
        if item_layer != layer || item_id == id {
            continue;
        }
        if item_end <= start + 1e-6 {
            previous_end = previous_end.max(item_end);
        } else if item_start >= end - 1e-6 {
            next_start = next_start.min(item_start);
        }
    }
    (previous_end.max(0.0), next_start)
}

/// Legacy edits stored every overlay on layer 0. Pack only when overlaps exist, preserving
/// already valid explicit layer assignments.
pub fn normalize_overlay_layers(edits: &mut EditModel) {
    #[derive(Clone, Copy)]
    struct Slot {
        layer: u16,
        start: f64,
        end: f64,
        order: usize,
        target: OverlayRef,
    }
    let mut slots = Vec::new();
    let mut order = 0_usize;
    for (index, text) in edits.texts.iter().enumerate() {
        slots.push(Slot {
            layer: text.layer,
            start: text.start,
            end: text.end,
            order,
            target: OverlayRef::Text(index),
        });
        order += 1;
    }
    for (index, graphic) in edits.graphics.iter().enumerate() {
        slots.push(Slot {
            layer: graphic.layer,
            start: graphic.start,
            end: graphic.end,
            order,
            target: OverlayRef::Graphic(index),
        });
        order += 1;
    }
    for (index, cue) in edits.captions.iter().enumerate() {
        slots.push(Slot {
            layer: cue.layer,
            start: cue.start,
            end: cue.end,
            order,
            target: OverlayRef::Caption(index),
        });
        order += 1;
    }
    let mut valid = true;
    'check: for (index, a) in slots.iter().enumerate() {
        for b in &slots[index + 1..] {
            if a.layer == b.layer && overlay_ranges_overlap(a.start, a.end, b.start, b.end) {
                valid = false;
                break 'check;
            }
        }
    }
    if valid {
        return;
    }
    slots.sort_by(|a, b| {
        a.start
            .partial_cmp(&b.start)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.order.cmp(&b.order))
    });
    let mut lane_ends: Vec<f64> = Vec::new();
    for slot in &mut slots {
        let mut placed = None;
        for (lane_index, last_end) in lane_ends.iter_mut().enumerate() {
            if slot.start >= *last_end - 1e-6 {
                *last_end = slot.end;
                placed = Some(lane_index);
                break;
            }
        }
        let lane = if let Some(lane_index) = placed {
            lane_index
        } else {
            lane_ends.push(slot.end);
            lane_ends.len() - 1
        };
        slot.layer = lane.min(u16::MAX as usize) as u16;
        match slot.target {
            OverlayRef::Text(index) => edits.texts[index].layer = slot.layer,
            OverlayRef::Graphic(index) => edits.graphics[index].layer = slot.layer,
            OverlayRef::Caption(index) => edits.captions[index].layer = slot.layer,
        }
    }
}

/// Compacts overlay layers to consecutive numbers after a delete so empty lanes do not linger
/// between the remaining overlays. Relative stacking order is preserved.
fn compact_overlay_layers(edits: &mut EditModel) {
    let mut layers: Vec<u16> = edits
        .texts
        .iter()
        .map(|text| text.layer)
        .chain(edits.graphics.iter().map(|graphic| graphic.layer))
        .chain(edits.captions.iter().map(|cue| cue.layer))
        .collect();
    layers.sort_unstable();
    layers.dedup();
    if layers.iter().enumerate().all(|(index, &layer)| index == usize::from(layer)) {
        return;
    }
    for text in &mut edits.texts {
        text.layer = layers.binary_search(&text.layer).unwrap_or(0) as u16;
    }
    for graphic in &mut edits.graphics {
        graphic.layer = layers.binary_search(&graphic.layer).unwrap_or(0) as u16;
    }
    for cue in &mut edits.captions {
        cue.layer = layers.binary_search(&cue.layer).unwrap_or(0) as u16;
    }
}

/// Resolves a move drag to its target layer, creating at most one new layer below.
fn overlay_move_layer(origin: &EditModel, original_layer: u16, delta_y: f32) -> u16 {
    if delta_y.abs() < 1e-3 {
        return original_layer;
    }
    let step = (delta_y / OVERLAY_LAYER_STEP).round() as i32;
    let highest = i32::from(max_overlay_layer(origin)).saturating_add(1);
    (i32::from(original_layer).saturating_add(step)).clamp(0, highest) as u16
}

/// Prepared audio track metadata for one source and stream index.
pub fn audio_track_for(state: &State, source: u16, stream_index: u32) -> Option<&PreparedTrack> {
    if source == 0 {
        return state.prepared.as_ref()?.tracks.iter().find(|t| t.stream_index == stream_index);
    }
    let edits = state.edits.as_ref()?;
    let clip_id = edits.sources.get(usize::from(source) - 1)?;
    state.editor.extra_sources.get(clip_id)?.tracks.iter().find(|t| t.stream_index == stream_index)
}

/// Display label for an audio track from any source.
pub fn audio_track_label(state: &State, source: u16, stream_index: u32) -> String {
    audio_track_for(state, source, stream_index)
        .map(|track| track.label.trim().to_string())
        .filter(|label| !label.is_empty())
        .unwrap_or_else(|| format!("Audio {stream_index}"))
}

/// The amplitude where the timeline waveform reaches its display floor (about -60 dBFS).
pub const WAVEFORM_SILENCE_AMPLITUDE: f32 = 0.001;

/// RMS is drawn at its true envelope height inside the peaks. The outer peak outline already
/// separates loudness from the brighter RMS body, so no extra squeeze is needed.
pub const RMS_RIBBON_SCALE: f32 = 1.0;

/// Maps a signed full-scale amplitude (`-1..1`) to a signed square-root display level. Unlike
/// a 60 dB curve, this keeps quiet dialogue readable without flattening normal peaks and
/// compressed music into a full-height block; the silence floor keeps noise-only tracks flat.
pub fn waveform_display_level(amplitude: f32) -> f32 {
    if !amplitude.is_finite() || amplitude.abs() <= WAVEFORM_SILENCE_AMPLITUDE {
        return 0.0;
    }
    let amplitude = amplitude.clamp(-1.0, 1.0);
    amplitude.signum() * amplitude.abs().sqrt()
}

fn waveform_polygon(
    count: usize,
    width: f32,
    height: f32,
    mut high_at: impl FnMut(usize) -> f32,
    mut low_at: impl FnMut(usize) -> f32,
) -> Vec<[f32; 2]> {
    if count == 0 {
        return Vec::new();
    }
    let center_y = height / 2.0;
    let max_half = (height / 2.0 - 0.4).max(1.0);
    let cell = width.max(1.0) / count as f32;
    let mut points = Vec::with_capacity(count * 4);
    for index in 0..count {
        let x0 = index as f32 * cell;
        let x1 = (index + 1) as f32 * cell;
        let y = center_y - high_at(index).clamp(0.0, 1.0) * max_half;
        points.push([x0, y]);
        points.push([x1, y]);
    }
    for index in (0..count).rev() {
        let x0 = index as f32 * cell;
        let x1 = (index + 1) as f32 * cell;
        let y = center_y + (-low_at(index).clamp(-1.0, 0.0)) * max_half;
        points.push([x1, y]);
        points.push([x0, y]);
    }
    points
}

/// Builds one closed, mirrored stepped envelope polygon from signed min/max sample levels:
/// one flat-topped column per pixel column, as DAW peak views do. Stepping between columns
/// keeps transients crisp instead of smoothing them into rounded blobs.
pub fn waveform_envelope_points(
    mins: &[f32],
    maxs: &[f32],
    width: f32,
    height: f32,
) -> Vec<[f32; 2]> {
    let count = mins.len().min(maxs.len());
    waveform_polygon(count, width, height, |index| maxs[index], |index| mins[index])
}

/// Symmetric stepped envelope for RMS bands and peak-only callers.
pub fn waveform_ribbon_points(levels: &[f32], width: f32, height: f32) -> Vec<[f32; 2]> {
    waveform_polygon(
        levels.len(),
        width,
        height,
        |index| levels[index].abs().clamp(0.0, 1.0),
        |index| -levels[index].abs().clamp(0.0, 1.0),
    )
}

/// Reduces one source range into per-column signed min/max and RMS samples. Min/max keep the
/// extreme samples so transients never disappear when zoomed out; RMS combines overlapping
/// cached buckets by energy and duration rather than averaging square roots.
#[allow(clippy::too_many_arguments)]
pub fn audio_waveform_envelope(
    mins: &[f32],
    maxs: &[f32],
    rms: &[f32],
    source_duration: f64,
    source_start: f64,
    source_end: f64,
    reverse: bool,
    columns: usize,
) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
    let columns = columns.max(1);
    let len = mins.len().min(maxs.len());
    if len == 0
        || !source_duration.is_finite()
        || !source_start.is_finite()
        || !source_end.is_finite()
        || source_end <= source_start
    {
        return (vec![0.0; columns], vec![0.0; columns], vec![0.0; columns]);
    }
    let duration = source_duration.max(source_end).max(1e-6);
    let span = source_end - source_start;
    let has_rms = rms.len() >= len;
    let mut out_mins = vec![0.0_f32; columns];
    let mut out_maxs = vec![0.0_f32; columns];
    let mut out_rms = vec![0.0_f32; columns];
    for index in 0..columns {
        let from = index as f64 / columns as f64;
        let to = (index + 1) as f64 / columns as f64;
        let (start, end) = if reverse {
            (source_end - span * to, source_end - span * from)
        } else {
            (source_start + span * from, source_start + span * to)
        };
        let lo = (start / duration * len as f64).clamp(0.0, len as f64);
        let hi = (end / duration * len as f64).clamp(0.0, len as f64);
        if hi <= lo {
            continue;
        }
        let first = (lo.floor() as usize).min(len - 1);
        let after_last = ((hi.ceil() as usize).max(first + 1)).min(len);
        let low = mins[first..after_last].iter().copied().fold(0.0_f32, f32::min).clamp(-1.0, 0.0);
        let high = maxs[first..after_last].iter().copied().fold(0.0_f32, f32::max).clamp(0.0, 1.0);
        out_mins[index] = low;
        out_maxs[index] = high;
        let peak = (-low).max(high);
        if has_rms {
            let mut energy = 0.0_f64;
            let mut weight = 0.0_f64;
            for (bucket, value) in rms.iter().enumerate().take(after_last).skip(first) {
                let overlap = (hi.min(bucket as f64 + 1.0) - lo.max(bucket as f64)).max(0.0);
                if overlap > 0.0 {
                    let value = if value.is_finite() { value.clamp(0.0, 1.0) } else { 0.0 };
                    let value = f64::from(value);
                    energy += value * value * overlap;
                    weight += overlap;
                }
            }
            if weight > 0.0 {
                out_rms[index] = ((energy / weight).sqrt() as f32).min(peak).clamp(0.0, 1.0);
            }
        } else {
            out_rms[index] = (peak * 0.62).clamp(0.0, 1.0);
        }
    }
    (out_mins, out_maxs, out_rms)
}

/// Filters one prepared track's peaks over a source range into visual samples.
/// Like a DAW's per-pixel peak view, each column takes the loudest full-scale summary bucket
/// it overlaps so zooming out never drops transients between sampled points.
pub fn audio_waveform_bars(
    peaks: &[f32],
    source_duration: f64,
    source_start: f64,
    source_end: f64,
    reverse: bool,
    bars: usize,
) -> Vec<f32> {
    let bars = bars.max(1);
    let duration = source_duration.max(source_end).max(1e-6);
    if peaks.is_empty() || source_end <= source_start {
        return vec![0.0; bars];
    }
    let len = peaks.len();
    let span = source_end - source_start;
    let mut out = Vec::with_capacity(bars);
    for index in 0..bars {
        let from = index as f64 / bars as f64;
        let to = (index + 1) as f64 / bars as f64;
        let (start, end) = if reverse {
            (source_end - span * to, source_end - span * from)
        } else {
            (source_start + span * from, source_start + span * to)
        };
        let first = ((start / duration) * len as f64).floor().clamp(0.0, (len - 1) as f64) as usize;
        let after_last =
            ((end / duration) * len as f64).ceil().clamp((first + 1) as f64, len as f64) as usize;
        let loudest = peaks[first..after_last].iter().copied().fold(0.0_f32, f32::max);
        out.push(loudest.clamp(0.0, 1.0));
    }
    out
}

/// The source range (seconds) covered by the primary clip's spans.
fn primary_source_range(edits: &EditModel, duration: f64) -> (f64, f64) {
    let duration = duration.max(MIN_TRIM_SECONDS);
    let mut start = f64::INFINITY;
    let mut end = 0.0_f64;
    for span in edits.spans() {
        if span.source == 0 {
            start = start.min(span.start);
            end = end.max(span.end);
        }
    }
    if !start.is_finite() || end - start < 1e-3 {
        return (0.0, duration);
    }
    let start = start.clamp(0.0, (duration - 1e-3).max(0.0));
    let end = end.clamp(start + 1e-3, duration.max(start + 1e-3));
    (start, end)
}

/// Drops a selection that no longer exists after an edit, undo or redo.
pub fn clamp_selection(state: &mut State) {
    let Some(edits) = &state.edits else {
        state.editor.selection = EditorSelection::None;
        state.editor.inspector_tab = InspectorTab::General;
        return;
    };
    let valid = match &state.editor.selection {
        EditorSelection::None => true,
        EditorSelection::Segment(index) => *index < edits.spans().len(),
        EditorSelection::Text(id) => edits.texts.iter().any(|text| &text.id == id),
        EditorSelection::Graphic(id) => edits.graphics.iter().any(|item| &item.id == id),
        EditorSelection::Caption(id) => edits.captions.iter().any(|cue| &cue.id == id),
        EditorSelection::AudioClip(id) => {
            edits.audio_detached && edits.audio_clips.iter().any(|clip| &clip.id == id)
        }
        EditorSelection::Gap(index) => {
            edits.segments.get(*index).is_some_and(|span| span.gap_before > 1e-4)
        }
    };
    if !valid {
        state.editor.selection = EditorSelection::None;
        state.editor.inspector_tab = InspectorTab::General;
    }
}

/// Applies the editor's text-edit buffer when the selected text changes or undo runs.
pub fn sync_text_buffer(state: &mut State) {
    let text = match (&state.editor.selection, &state.edits) {
        (EditorSelection::Text(id), Some(edits)) => {
            edits.texts.iter().find(|text| &text.id == id).map(|text| text.text.clone())
        }
        _ => None,
    };
    if let Some(text) = text {
        state.editor.text_edit = rune::TextEdit::new(text);
    } else {
        state.editor.text_edit = rune::TextEdit::new("");
    }
    let caption = match (&state.editor.selection, &state.edits) {
        (EditorSelection::Caption(id), Some(edits)) => {
            edits.captions.iter().find(|cue| &cue.id == id).map(|cue| cue.text.clone())
        }
        _ => None,
    };
    if let Some(text) = caption {
        state.editor.caption_edit = rune::TextEdit::new(text);
    } else {
        state.editor.caption_edit = rune::TextEdit::new("");
    }
}

/// Compares edit content without treating live-preview version bumps as changes.
pub(crate) fn same_edit_content(a: &EditModel, b: &EditModel) -> bool {
    if a.version == b.version {
        return a == b;
    }
    let mut left = a.clone();
    left.version = b.version;
    left == *b
}

/// Removes `[cut_start, cut_end)` from overlays and markers, trimming any that
/// straddle the cut and shifting everything after it left.
fn ripple_cut_overlays(edits: &mut EditModel, cut_start: f64, cut_end: f64) {
    let removed = (cut_end - cut_start).max(0.0);
    if removed <= 1e-9 {
        return;
    }
    let cut_text = |start: f64, end: f64| -> Option<(f64, f64)> {
        if end <= cut_start + 1e-6 {
            Some((start, end))
        } else if start >= cut_end - 1e-6 {
            Some((start - removed, end - removed))
        } else {
            let left = if start < cut_start { start } else { cut_start };
            let right = if end > cut_end { cut_start + (end - cut_end) } else { cut_start };
            (right - left >= 0.1).then_some((left, right))
        }
    };
    edits.texts.retain_mut(|text| {
        if let Some((start, end)) = cut_text(text.start, text.end) {
            text.start = start;
            text.end = end;
            true
        } else {
            false
        }
    });
    edits.graphics.retain_mut(|graphic| {
        if let Some((start, end)) = cut_text(graphic.start, graphic.end) {
            graphic.start = start;
            graphic.end = end;
            true
        } else {
            false
        }
    });
    edits.captions.retain_mut(|cue| {
        if let Some((start, end)) = cut_text(cue.start, cue.end) {
            cue.start = start;
            cue.end = end;
            true
        } else {
            false
        }
    });
    edits.markers.retain(|marker| *marker < cut_start || *marker > cut_end);
    for marker in &mut edits.markers {
        if *marker > cut_end {
            *marker -= removed;
        }
    }
    ripple_cut_audio_clips(edits, cut_start, cut_end);
}

/// Applies the gap consequence of trimming one segment edge. The dragged edge stays where
/// the pointer put it and no other clip moves; empty time is just black timeline space.
#[allow(clippy::too_many_arguments)]
fn apply_trim_layout(
    edits: &mut EditModel,
    index: usize,
    is_start: bool,
    origin_gap: f64,
    origin_length: f64,
    new_length: f64,
    origin_next_gap: Option<f64>,
) {
    let delta_len = new_length - origin_length;
    if is_start {
        edits.segments[index].gap_before = (origin_gap - delta_len).max(0.0);
    } else if let Some(next_gap) = origin_next_gap {
        edits.segments[index + 1].gap_before = (next_gap - delta_len).max(0.0);
    }
}

/// Closes one leading gap and ripples everything after it left to close the hole.
fn close_gap_in(edits: &mut EditModel, index: usize) -> bool {
    let Some(span) = edits.segments.get(index) else { return false };
    let gap = span.gap_before.max(0.0);
    if gap <= 1e-4 {
        return false;
    }
    let mut cursor = 0.0;
    for previous in &edits.segments[..index] {
        cursor += previous.gap_before.max(0.0) + previous.length();
    }
    ripple_cut_overlays(edits, cursor, cursor + gap);
    edits.segments[index].gap_before = 0.0;
    edits.sync_trim_bounds();
    clamp_texts_and_markers(edits);
    true
}

/// Clamps overlays and markers after a trim shortened or lengthened the timeline.
pub fn clamp_texts_and_markers(edits: &mut EditModel) {
    let total = edits.duration();
    edits.texts.retain_mut(|text| {
        text.start = text.start.clamp(0.0, (total - 0.05).max(0.0));
        text.end = text.end.clamp((text.start + 0.02).min(total), total);
        let length = (text.end - text.start).max(0.0);
        text.keyframes.retain(|key| key.at <= length + 0.05);
        for key in &mut text.keyframes {
            key.at = key.at.clamp(0.0, length);
        }
        text.end - text.start >= 0.04
    });
    edits.graphics.retain_mut(|graphic| {
        graphic.start = graphic.start.clamp(0.0, (total - 0.05).max(0.0));
        graphic.end = graphic.end.clamp((graphic.start + 0.02).min(total), total);
        sanitize_graphic(graphic, total);
        graphic.end - graphic.start >= 0.04
    });
    edits.captions.retain_mut(|cue| {
        cue.start = cue.start.clamp(0.0, (total - 0.05).max(0.0));
        cue.end = cue.end.clamp((cue.start + 0.02).min(total), total);
        !cue.text.trim().is_empty() && cue.end - cue.start >= 0.04
    });
    edits.markers.retain(|marker| marker.is_finite() && (0.0..=total).contains(marker));
}

/// Keeps a graphic overlay inside valid geometry bounds.
fn sanitize_graphic(graphic: &mut GraphicOverlay, total: f64) {
    graphic.start = graphic.start.clamp(0.0, (total - 0.05).max(0.0));
    graphic.end = graphic.end.clamp((graphic.start + 0.02).min(total), total);
    graphic.x = if graphic.x.is_finite() { graphic.x.clamp(0.0, 1.0) } else { 0.5 };
    graphic.y = if graphic.y.is_finite() { graphic.y.clamp(0.0, 1.0) } else { 0.5 };
    graphic.width = if graphic.width.is_finite() { graphic.width.clamp(0.01, 1.0) } else { 0.3 };
    graphic.height =
        if graphic.height.is_finite() { graphic.height.clamp(0.01, 1.0) } else { 0.24 };
    graphic.opacity =
        if graphic.opacity.is_finite() { graphic.opacity.clamp(0.0, 1.0) } else { 1.0 };
    graphic.blur = if graphic.blur.is_finite() { graphic.blur.clamp(1.0, 80.0) } else { 20.0 };
    graphic.radius = if graphic.radius.is_finite() { graphic.radius.clamp(0.0, 0.5) } else { 0.12 };
}

/// Clamps motion keys into the overlay's current length and keeps them ordered.
fn sanitize_text_keys(text: &mut TextOverlay) {
    let length = (text.end - text.start).max(0.0);
    text.keyframes.sort_by(|a, b| a.at.partial_cmp(&b.at).unwrap_or(std::cmp::Ordering::Equal));
    text.keyframes.retain(|key| key.at.is_finite() && (-0.05..=length + 0.05).contains(&key.at));
    for key in &mut text.keyframes {
        key.at = key.at.clamp(0.0, length);
        key.x = if key.x.is_finite() { key.x.clamp(0.0, 1.0) } else { 0.5 };
        key.y = if key.y.is_finite() { key.y.clamp(0.0, 1.0) } else { 0.5 };
        key.scale = if key.scale.is_finite() { key.scale.clamp(0.25, 4.0) } else { 1.0 };
        key.opacity = if key.opacity.is_finite() { key.opacity.clamp(0.0, 1.0) } else { 1.0 };
    }
}

fn sanitize_track_keys(track: &mut TrackEdit) {
    track.keyframes.retain(|key| key.at.is_finite() && key.at >= 0.0 && key.at <= 86_400.0);
    track.keyframes.sort_by(|a, b| a.at.partial_cmp(&b.at).unwrap_or(std::cmp::Ordering::Equal));
    track.keyframes.truncate(512);
    for key in &mut track.keyframes {
        key.volume = if key.volume.is_finite() { key.volume.clamp(0.0, 2.0) } else { 1.0 };
    }
}

impl State {
    /// The edited timeline duration.
    pub fn editor_duration(&self) -> f64 {
        self.edits.as_ref().map_or(0.0, EditModel::duration)
    }

    /// Extra trailing timeline workspace shown after the edited content, in seconds. This is
    /// only working room for placing clips; it never plays or exports.
    pub fn editor_workspace_tail(&self) -> f64 {
        let content = self.editor_duration().max(0.0);
        (content * WORKSPACE_TAIL_FRACTION).clamp(WORKSPACE_TAIL_MIN, WORKSPACE_TAIL_MAX)
    }

    /// Edited content plus the visible trailing workspace.
    pub fn editor_workspace_duration(&self) -> f64 {
        (self.editor_duration() + self.editor_workspace_tail()).max(0.1)
    }

    /// The timeline view length in seconds. It never shrinks below the edited content or its
    /// trailing workspace; trimming keeps the old scale so the trimmed-away time stays visible
    /// until release/Fit.
    pub fn editor_view_duration(&self) -> f64 {
        self.editor_workspace_duration().max(self.editor.timeline_view).max(0.1)
    }

    /// Current horizontal timeline magnification, clamped to the supported range.
    pub fn editor_timeline_zoom(&self) -> f32 {
        if self.editor.timeline_zoom.is_finite() {
            self.editor.timeline_zoom.clamp(MIN_TIMELINE_ZOOM, MAX_TIMELINE_ZOOM)
        } else {
            1.0
        }
    }

    /// Zooms the horizontal timeline around the middle of the visible window.
    pub fn editor_timeline_zoom_by(&mut self, tx: &mut rune::Tx, factor: f32) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let old_zoom = self.editor_timeline_zoom();
        let new_zoom = (old_zoom * factor).clamp(MIN_TIMELINE_ZOOM, MAX_TIMELINE_ZOOM);
        if (new_zoom - old_zoom).abs() < 1e-3 {
            return;
        }
        let view_duration = self.editor_view_duration().max(0.1);
        let viewport_w = self.editor.timeline_scroll_viewport_w.max(160.0);
        let pad = crate::editor_view::TL_PAD * 2.0;
        let base_w = (viewport_w - pad).max(80.0);
        let base_w = f64::from(base_w);
        let pad = f64::from(pad);
        let viewport_w = f64::from(viewport_w);
        let old_pps = base_w / view_duration * f64::from(old_zoom);
        let new_pps = base_w / view_duration * f64::from(new_zoom);
        let old_content_w = base_w * f64::from(old_zoom);
        let new_content_w = base_w * f64::from(new_zoom);
        let old_max_scroll = (old_content_w + pad - viewport_w).max(0.0);
        let new_max_scroll = (new_content_w + pad - viewport_w).max(0.0);
        let scroll_x =
            f64::from(self.editor.timeline_scroll_x.clamp(0.0, old_max_scroll.max(0.0) as f32));
        let anchor_x = scroll_x + viewport_w * 0.5;
        let anchor_time = ((anchor_x - f64::from(crate::editor_view::TL_PAD)) / old_pps.max(1e-4))
            .clamp(0.0, view_duration);
        let desired = (anchor_time * new_pps + f64::from(crate::editor_view::TL_PAD)
            - viewport_w * 0.5)
            .clamp(0.0, new_max_scroll) as f32;
        self.editor.timeline_zoom = new_zoom;
        self.editor.timeline_scroll_x = desired;
        self.editor.timeline_scroll_max = new_max_scroll as f32;
        tx.scroll_to_x("editor-timeline-scroll", desired);
    }

    /// Returns the timeline to fit-to-width at 1x zoom and scrolls back to the start.
    pub fn editor_timeline_fit(&mut self, tx: &mut rune::Tx) {
        self.editor.timeline_zoom = 1.0;
        self.editor.timeline_view = self.editor_workspace_duration();
        self.editor.timeline_scroll_x = 0.0;
        self.editor.timeline_scroll_max = 0.0;
        tx.scroll_to_x("editor-timeline-scroll", 0.0);
    }

    /// Effective editor panel sizes after clamping the stored preferences to the current
    /// window. Returns `(assets_width, inspector_width, timeline_height)`.
    pub fn editor_layout(&self) -> (f32, f32, f32) {
        self.editor_clamp_layout(
            self.editor.assets_w,
            self.editor.inspector_w,
            self.editor.timeline_h,
        )
    }

    fn editor_clamp_layout(&self, assets: f32, inspector: f32, timeline: f32) -> (f32, f32, f32) {
        const MIN_ASSETS_W: f32 = 480.0;
        const MAX_ASSETS_W: f32 = 760.0;
        const MIN_INSPECTOR_W: f32 = 280.0;
        const MAX_INSPECTOR_W: f32 = 560.0;
        const CENTER_MIN_W: f32 = 320.0;
        const SPLITTERS_W: f32 = 10.0;

        let window_w =
            if self.window.0.is_finite() && self.window.0 > 0.0 { self.window.0 } else { 1280.0 };
        let window_h =
            if self.window.1.is_finite() && self.window.1 > 0.0 { self.window.1 } else { 800.0 };
        let finite_or = |value: f32, fallback: f32| {
            if value.is_finite() { value } else { fallback }
        };
        let assets = finite_or(assets, DEFAULT_ASSETS_WIDTH);
        let inspector = finite_or(inspector, DEFAULT_INSPECTOR_WIDTH);
        let timeline = finite_or(timeline, DEFAULT_TIMELINE_HEIGHT);

        // On narrow windows the minimums themselves ease down so the preview never
        // disappears between the two side panels.
        let min_assets = MIN_ASSETS_W.min((window_w * 0.34).max(220.0));
        let min_inspector = MIN_INSPECTOR_W.min((window_w * 0.24).max(200.0));
        let max_assets = MAX_ASSETS_W.min((window_w * 0.36).max(min_assets));
        let max_inspector = MAX_INSPECTOR_W.min((window_w * 0.30).max(min_inspector));
        let mut assets = assets.clamp(min_assets, max_assets);
        let mut inspector = inspector.clamp(min_inspector, max_inspector);

        // Keep the center preview usable on narrower windows. Shrink the inspector first,
        // then the assets panel, but never below their readable minimums.
        let max_sum = (window_w - CENTER_MIN_W - SPLITTERS_W).max(min_assets + min_inspector);
        if assets + inspector > max_sum {
            let mut excess = assets + inspector - max_sum;
            let from_inspector = excess.min((inspector - min_inspector).max(0.0));
            inspector -= from_inspector;
            excess -= from_inspector;
            assets = (assets - excess).max(min_assets);
        }

        let max_timeline = (window_h * MAX_TIMELINE_FRACTION).max(MIN_TIMELINE_HEIGHT);
        // Zero (or any non-positive value) means auto-fit; keep it as the sentinel so the
        // timeline can size itself from the tracks it currently shows.
        let timeline =
            if timeline <= 0.0 { 0.0 } else { timeline.clamp(MIN_TIMELINE_HEIGHT, max_timeline) };
        (assets, inspector, timeline)
    }

    /// Effective timeline dock height. With no explicit drag size, fit the panel to its
    /// tracks plus a small breathing-room pad instead of leaving a tall empty deck.
    pub fn editor_timeline_height(&self, content_height: f32) -> f32 {
        let window_h =
            if self.window.1.is_finite() && self.window.1 > 0.0 { self.window.1 } else { 800.0 };
        let max_height = (window_h * MAX_TIMELINE_FRACTION).max(MIN_TIMELINE_HEIGHT);
        let preferred = if self.editor.timeline_h.is_finite() && self.editor.timeline_h > 0.0 {
            self.editor.timeline_h
        } else {
            (content_height + AUTO_TIMELINE_PAD).max(MIN_TIMELINE_HEIGHT)
        };
        preferred.clamp(MIN_TIMELINE_HEIGHT, max_height)
    }

    pub fn editor_begin_layout_drag(&mut self, pane: EditorResize) {
        self.editor.layout_origin =
            Some((self.editor.assets_w, self.editor.inspector_w, self.editor.timeline_h));
        self.editor.layout_raw_timeline = self.editor.timeline_h;
        self.editor.layout_drag = Some(pane);
    }

    pub fn editor_begin_timeline_resize(&mut self, current_height: f32) {
        self.editor.layout_origin =
            Some((self.editor.assets_w, self.editor.inspector_w, current_height));
        self.editor.layout_raw_timeline = self.editor.timeline_h;
        self.editor.layout_drag = Some(EditorResize::Timeline);
    }

    /// Clamps a persisted layout preference independently of the current window, so a drag in
    /// a small window never shrinks the stored size used after the window grows again.
    fn editor_clamp_preference(assets: f32, inspector: f32, timeline: f32) -> (f32, f32, f32) {
        let finite_or = |value: f32, fallback: f32| {
            if value.is_finite() { value } else { fallback }
        };
        let assets = finite_or(assets, DEFAULT_ASSETS_WIDTH).clamp(220.0, 760.0);
        let inspector = finite_or(inspector, DEFAULT_INSPECTOR_WIDTH).clamp(200.0, 560.0);
        let timeline = if !timeline.is_finite() || timeline <= 0.0 {
            0.0
        } else {
            timeline.clamp(MIN_TIMELINE_HEIGHT, 2000.0)
        };
        (assets, inspector, timeline)
    }

    pub fn editor_drag_layout(&mut self, pane: EditorResize, dx: f32, dy: f32) {
        if !dx.is_finite() || !dy.is_finite() {
            return;
        }
        let Some((assets, inspector, timeline)) = self.editor.layout_origin else {
            return;
        };
        let candidate = match pane {
            EditorResize::Assets => (assets + dx, inspector, timeline),
            EditorResize::Inspector => (assets, inspector - dx, timeline),
            EditorResize::Timeline => (assets, inspector, (timeline - dy).max(MIN_TIMELINE_HEIGHT)),
        };
        let (assets, inspector, timeline) =
            Self::editor_clamp_preference(candidate.0, candidate.1, candidate.2);
        self.editor.assets_w = assets;
        self.editor.inspector_w = inspector;
        self.editor.timeline_h = timeline;
    }

    pub fn editor_finish_layout_drag(&mut self, cancelled: bool) {
        let Some(origin) = self.editor.layout_origin.take() else {
            self.editor.layout_drag = None;
            return;
        };
        self.editor.layout_drag = None;
        if cancelled {
            self.editor.assets_w = origin.0;
            self.editor.inspector_w = origin.1;
            self.editor.timeline_h = self.editor.layout_raw_timeline;
            self.editor.layout_raw_timeline = 0.0;
            return;
        }
        let timeline_changed =
            (self.editor.timeline_h - self.editor.layout_raw_timeline).abs() > 0.01;
        self.editor.layout_raw_timeline = 0.0;
        let changed = (self.editor.assets_w - origin.0).abs() > 0.01
            || (self.editor.inspector_w - origin.1).abs() > 0.01
            || timeline_changed;
        if changed {
            self.save_editor_layout();
        }
    }

    /// Double-clicking a divider restores that panel's default size.
    pub fn editor_reset_layout(&mut self, pane: EditorResize) {
        let (assets, inspector, timeline) =
            (self.editor.assets_w, self.editor.inspector_w, self.editor.timeline_h);
        let candidate = match pane {
            EditorResize::Assets => (DEFAULT_ASSETS_WIDTH, inspector, timeline),
            EditorResize::Inspector => (assets, DEFAULT_INSPECTOR_WIDTH, timeline),
            EditorResize::Timeline => (assets, inspector, DEFAULT_TIMELINE_HEIGHT),
        };
        let (assets, inspector, timeline) =
            Self::editor_clamp_preference(candidate.0, candidate.1, candidate.2);
        self.editor.assets_w = assets;
        self.editor.inspector_w = inspector;
        self.editor.timeline_h = timeline;
        self.editor.layout_drag = None;
        self.editor.layout_origin = None;
        self.editor.layout_raw_timeline = 0.0;
        self.save_editor_layout();
    }

    fn save_editor_layout(&self) {
        if self.persist_editor_layout {
            let (assets, inspector, timeline) = Self::editor_clamp_preference(
                self.editor.assets_w,
                self.editor.inspector_w,
                self.editor.timeline_h,
            );
            EditorLayoutPreferences {
                assets_width: assets,
                inspector_width: inspector,
                timeline_height: timeline,
            }
            .save();
        }
    }

    /// Shows the frame at a timeline instant without creating an edit or moving the playhead
    /// permanently. Used while dragging a trim handle.
    fn editor_show_frame(&mut self, seconds: f64) {
        let seconds =
            if seconds.is_finite() { seconds.clamp(0.0, self.editor_duration()) } else { 0.0 };
        self.editor.playhead_fallback = seconds;
        if self.preview.is_some() {
            self.seek(seconds);
        }
    }

    fn editor_segment_edge_time(&self, index: usize, is_start: bool) -> Option<f64> {
        let edits = self.edits.as_ref()?;
        let spans = edits.spans();
        let mut cursor = 0.0;
        for (position, span) in spans.iter().enumerate() {
            cursor += span.gap_before.max(0.0);
            let content_start = cursor;
            let content_end = content_start + span.length();
            if position == index {
                return Some(if is_start {
                    content_start.clamp(0.0, edits.duration())
                } else {
                    (content_end - 0.001).clamp(content_start, edits.duration())
                });
            }
            cursor = content_end;
        }
        None
    }

    /// Whether the editor has a decoded clip and edits to show.
    pub fn editor_ready(&self) -> bool {
        self.prepared.is_some() && self.edits.is_some()
    }

    /// Opens another library clip in the editor as a fresh standalone draft, leaving the
    /// previous draft and both source recordings untouched.
    pub fn editor_open_clip(&mut self, clip_id: String) {
        if self.exporting {
            return;
        }
        if self.selected_clip.as_deref() == Some(clip_id.as_str()) && self.prepared.is_some() {
            return;
        }
        self.begin_new_draft_for_clip(clip_id);
    }

    /// Called when the controller finishes preparing a clip for the editor.
    pub(crate) fn editor_loaded(&mut self, clip: PreparedClip, mut edits: EditModel) {
        prepare_loaded_edits(&mut edits, clip.duration_seconds);
        self.preview = Some(crate::preview::Preview::open(clip.clone(), edits.clone()));
        self.edits = Some(edits);
        self.prepared = Some(clip);
        self.editor_strip = None;
        self.live_edit_origin = None;
        self.editor_refresh_filmstrip();
        self.preview_generation = 0;
        self.notice = None;
        self.editor.reset_for_clip();
        self.editor.timeline_view = self.editor_workspace_duration();
        self.update_preview_mix();
        self.sync_editor_text_buffer();
        self.editor_refresh_graphic_pixels();
        let missing: Vec<String> =
            self.edits.as_ref().map(|edits| edits.sources.clone()).unwrap_or_default();
        if self.connection == Connection::Ready {
            for clip_id in missing {
                if !self.editor.extra_sources.contains_key(&clip_id) {
                    self.send(Action::PrepareEditorSource(clip_id), None);
                }
            }
        }
    }

    /// Restarts the editor filmstrip when the kept source range changes, so a clip trimmed
    /// to a few seconds of a long recording decodes frames from that range instead of
    /// repeating one sparse sample from the full recording.
    pub(crate) fn editor_refresh_filmstrip(&mut self) {
        if self.view != View::Editor {
            return;
        }
        let Some(prepared) = &self.prepared else { return };
        let Some(edits) = &self.edits else { return };
        let (start, end) = primary_source_range(edits, prepared.duration_seconds);
        if let Some(strip) = &self.editor_strip {
            let (old_start, old_end) = strip.range();
            if (old_start - start).abs() < 0.01 && (old_end - end).abs() < 0.01 {
                return;
            }
        }
        let path = std::path::PathBuf::from(&prepared.path);
        let (width, height) = (prepared.width, prepared.height);
        let fps = self.selected().map_or(30, |summary| summary.fps.max(1));
        self.editor_strip = Some(crate::filmstrip::Filmstrip::start_range(
            path,
            start,
            end,
            width,
            height,
            fps,
            self.viewer_waker.clone(),
        ));
    }

    pub fn sync_editor_text_buffer(&mut self) {
        sync_text_buffer(self);
    }

    /// Updates the selection and returns the inspector to General whenever the selected item
    /// changes. Operations that keep the same selection preserve the active inspector tab.
    pub(crate) fn set_editor_selection(&mut self, selection: EditorSelection) {
        if self.editor.selection != selection {
            self.editor.selection = selection;
            self.editor.inspector_tab = InspectorTab::General;
        }
    }

    pub fn editor_select(&mut self, selection: EditorSelection) {
        self.commit_live_edit();
        self.set_editor_selection(selection);
        self.editor.inspector_tab = InspectorTab::General;
        self.sync_editor_text_buffer();
    }

    pub fn editor_clear_selection(&mut self) {
        self.commit_live_edit();
        self.set_editor_selection(EditorSelection::None);
        self.editor.inspector_tab = InspectorTab::General;
        self.sync_editor_text_buffer();
    }

    pub fn editor_set_inspector_tab(&mut self, tab: InspectorTab) {
        self.commit_live_edit();
        self.editor.inspector_tab = tab;
    }

    pub fn editor_set_tab(&mut self, tab: EditorTab) {
        self.commit_live_edit();
        self.editor.tab = tab;
        self.editor.assets_open = true;
    }

    pub fn editor_toggle_assets(&mut self) {
        self.editor.assets_open = !self.editor.assets_open;
    }

    /// Seeks the editor timeline, clamped to the edited duration.
    pub fn editor_seek(&mut self, seconds: f64) {
        let total = self.editor_duration().max(0.0);
        let seconds = seconds.clamp(0.0, total);
        self.editor.playhead_fallback = seconds;
        if self.preview.is_some() {
            self.seek(seconds);
        }
    }

    // ── kept spans ─────────────────────────────────────────────────────────

    /// Splits the kept span under the playhead. No-op when the playhead is too close to an edge,
    /// inside a gap, or the span is a freeze frame.
    pub fn editor_split(&mut self) {
        if let EditorSelection::AudioClip(id) = self.editor.selection.clone() {
            self.editor_split_audio_clip(&id);
            return;
        }
        let playhead = self.playhead();
        let mut split = None;
        if let Some(edits) = &self.edits {
            let spans = edits.spans();
            let mut cursor = 0.0;
            for (index, span) in spans.iter().enumerate() {
                cursor += span.gap_before.max(0.0);
                let content_start = cursor;
                let length = span.length();
                if playhead >= content_start + MIN_TRIM_SECONDS
                    && playhead <= content_start + length - MIN_TRIM_SECONDS
                    && !span.is_freeze()
                {
                    let local = (playhead - content_start).clamp(0.0, length);
                    let cut = span.source_at(local);
                    if cut - span.start >= 1e-4 && span.end - cut >= 1e-4 {
                        split = Some((index, cut));
                    }
                    break;
                }
                cursor = content_start + length;
                if playhead < cursor {
                    break;
                }
            }
        }
        let Some((index, cut)) = split else { return };
        self.change_edits(|edits| {
            if edits.segments.is_empty() {
                edits.segments = vec![EditSegment::new(edits.trim_start, edits.trim_end)];
            }
            if index < edits.segments.len() {
                let span = edits.segments[index];
                if span.reverse {
                    // The first played part is the higher source range; the original handover
                    // to the next span stays on the second played part. The split is adjacent.
                    edits.segments[index] = EditSegment {
                        start: cut,
                        end: span.end,
                        transition: TransitionKind::None,
                        ..span
                    };
                    edits.segments.insert(
                        index + 1,
                        EditSegment {
                            start: span.start,
                            end: cut,
                            gap_before: 0.0,
                            transition: span.transition,
                            transition_seconds: span.transition_seconds,
                            ..span
                        },
                    );
                } else {
                    edits.segments[index] =
                        EditSegment { end: cut, transition: TransitionKind::None, ..span };
                    edits
                        .segments
                        .insert(index + 1, EditSegment { start: cut, gap_before: 0.0, ..span });
                }
                edits.sync_trim_bounds();
                clamp_texts_and_markers(edits);
            }
        });
        self.set_editor_selection(EditorSelection::Segment(index + 1));
    }

    /// Duplicates the selected kept span right after itself and ripples later text overlays.
    pub fn editor_duplicate_segment(&mut self) {
        let EditorSelection::Segment(index) = self.editor.selection.clone() else { return };
        self.change_edits(|edits| {
            if index >= edits.segments.len() {
                return;
            }
            let span = edits.segments[index];
            let insert_time: f64 = edits.segments[..=index]
                .iter()
                .map(|span| span.gap_before.max(0.0) + span.length())
                .sum();
            let length = span.length();
            edits.segments.insert(index + 1, EditSegment { gap_before: 0.0, ..span });
            ripple_after_insert(edits, insert_time, length);
            edits.sync_trim_bounds();
            clamp_texts_and_markers(edits);
        });
        self.set_editor_selection(EditorSelection::Segment(index + 1));
    }

    /// Deletes the selected kept span, closing the gap and rippling later overlays.
    pub fn editor_delete_segment(&mut self) {
        let EditorSelection::Segment(index) = self.editor.selection.clone() else { return };
        let can_delete = self.edits.as_ref().is_some_and(|edits| edits.segments.len() > 1);
        if !can_delete {
            return;
        }
        self.change_edits(|edits| {
            if index >= edits.segments.len() || edits.segments.len() <= 1 {
                return;
            }
            let gap = edits.segments[index].gap_before.max(0.0);
            let removed_length = edits.segments[index].length();
            let next_gap = edits.segments.get(index + 1).map(|span| span.gap_before.max(0.0));
            edits.segments.remove(index);
            if let Some(next_gap) = next_gap
                && let Some(next) = edits.segments.get_mut(index)
            {
                // Leave empty space where the clip was; later clips stay where they are.
                next.gap_before = next_gap + gap + removed_length;
            }
            if let Some(last) = edits.segments.last_mut() {
                last.transition = TransitionKind::None;
            }
            edits.sync_trim_bounds();
            clamp_texts_and_markers(edits);
        });
        let remaining = self.edits.as_ref().map_or(0, |edits| edits.segments.len());
        self.set_editor_selection(if remaining == 0 {
            EditorSelection::None
        } else {
            EditorSelection::Segment(index.min(remaining - 1))
        });
    }

    /// Opens the native video picker for adding a clip stored outside the library.
    pub fn editor_choose_external_clip(&mut self, tx: &mut rune::Tx) {
        tx.open_file(
            rune::FileDialogOptions { title: "Choose a video clip".into(), ..Default::default() }
                .filter("Videos", &["mp4", "mov", "mkv", "webm", "m4v", "avi"]),
            |state: &mut State, result, _| match result {
                Ok(Some(path)) => match path.into_os_string().into_string() {
                    Ok(path) => state.editor_request_external_clip(path),
                    Err(_) => {
                        state.notice = Some(Notice::error("The video path must be valid Unicode."));
                    }
                },
                Ok(None) => {}
                Err(error) => {
                    state.notice =
                        Some(Notice::error(format!("Could not open the video picker: {error}")));
                }
            },
        );
    }

    pub fn editor_request_external_clip(&mut self, path: String) {
        if path.trim().is_empty() {
            return;
        }
        if let Some(prepared) = self.editor.extra_sources.get(&path).cloned() {
            self.editor_append_external_span(&path, prepared.duration_seconds);
            return;
        }
        if self.connection != Connection::Ready {
            self.notice = Some(Notice::error("Connect to the recorder to add an external clip."));
            return;
        }
        if self.send(Action::PrepareEditorSource(path.clone()), None) {
            self.editor.pending_external = Some(path);
            self.notice = Some(Notice::info("Preparing the external clip…"));
        } else {
            self.notice = Some(Notice::error("Could not reach the recorder to prepare the clip."));
        }
    }

    pub fn editor_append_external_span(&mut self, source_id: &str, duration: f64) {
        self.editor_insert_external_span(source_id, duration, None);
    }

    /// Adds an external clip to the timeline, inserting at `at` timeline seconds when given.
    pub fn editor_insert_external_span(&mut self, source_id: &str, duration: f64, at: Option<f64>) {
        if !duration.is_finite() || duration < MIN_TRIM_SECONDS {
            return;
        }
        let at = at.map(|raw| self.editor_clip_drop_time_for(duration, raw));
        let Some(edits) = &self.edits else { return };
        let source_index = edits
            .sources
            .iter()
            .position(|source| source == source_id)
            .map_or(edits.sources.len() as u16 + 1, |index| index as u16 + 1);
        let segment = EditSegment {
            start: 0.0,
            end: duration,
            source: source_index,
            ..EditSegment::new(0.0, duration)
        };
        let detached = edits.audio_detached;
        let streams: Vec<u32> = self
            .editor
            .extra_sources
            .get(source_id)
            .map(|clip| clip.tracks.iter().map(|track| track.stream_index).collect())
            .unwrap_or_default();
        let source_id = source_id.to_string();
        let mut inserted = None;
        self.change_edits(|edits| {
            if edits.segments.is_empty() {
                edits.segments.push(EditSegment::new(edits.trim_start, edits.trim_end));
            }
            if !edits.sources.iter().any(|source| source == &source_id) {
                edits.sources.push(source_id.clone());
            }
            let (index, start) = insert_span_at(edits, segment, at);
            if detached {
                for &stream_index in &streams {
                    edits.audio_clips.push(AudioClip::new(
                        format!("audio-{stream_index}-{}", laqtah_storage::storage::new_clip_id()),
                        source_index,
                        stream_index,
                        start,
                        segment.start,
                        segment.end,
                        segment.speed,
                        segment.reverse,
                    ));
                }
            }
            edits.sync_trim_bounds();
            inserted = Some(index);
        });
        if let Some(index) = inserted {
            self.set_editor_selection(EditorSelection::Segment(index));
            self.editor.inspector_tab = InspectorTab::General;
        }
        self.sync_editor_text_buffer();
    }

    /// Appends another library clip's full duration to the timeline as a new kept span.
    pub fn editor_add_library_clip(&mut self, clip: &ClipSummary) {
        self.editor_add_library_clip_at(clip, None);
    }

    /// Adds a library clip's full duration, inserting it at `at` timeline seconds when given.
    pub fn editor_add_library_clip_at(&mut self, clip: &ClipSummary, at: Option<f64>) {
        let duration = clip.duration_seconds;
        if !duration.is_finite() || duration < MIN_TRIM_SECONDS {
            return;
        }
        let clip_id = clip.clip_id.clone();
        let primary = self.edits.as_ref().is_some_and(|edits| edits.clip_id == clip_id);
        if !primary && self.connection != Connection::Ready {
            self.notice = Some(Notice::error("Connect to the recorder to add other clips."));
            return;
        }
        let source_index = if primary {
            0
        } else if let Some(edits) = &self.edits {
            edits
                .sources
                .iter()
                .position(|source| source == &clip_id)
                .map_or(edits.sources.len() as u16 + 1, |index| index as u16 + 1)
        } else {
            return;
        };
        let segment = EditSegment {
            start: 0.0,
            end: duration,
            source: source_index,
            ..EditSegment::new(0.0, duration)
        };
        let detached = self.edits.as_ref().is_some_and(|edits| edits.audio_detached);
        let streams: Vec<u32> = if primary {
            self.prepared
                .as_ref()
                .map(|clip| clip.tracks.iter().map(|track| track.stream_index).collect())
                .unwrap_or_default()
        } else {
            self.editor
                .extra_sources
                .get(&clip_id)
                .map(|clip| clip.tracks.iter().map(|track| track.stream_index).collect())
                .unwrap_or_default()
        };
        let at = at.map(|raw| self.editor_clip_drop_time_for(duration, raw));
        let mut inserted = None;
        self.change_edits(|edits| {
            if edits.segments.is_empty() {
                edits.segments.push(EditSegment::new(edits.trim_start, edits.trim_end));
            }
            if !primary && !edits.sources.iter().any(|source| source == &clip_id) {
                edits.sources.push(clip_id.clone());
            }
            let (index, start) = insert_span_at(edits, segment, at);
            if detached {
                for &stream_index in &streams {
                    edits.audio_clips.push(AudioClip::new(
                        format!("audio-{stream_index}-{}", laqtah_storage::storage::new_clip_id()),
                        source_index,
                        stream_index,
                        start,
                        segment.start,
                        segment.end,
                        segment.speed,
                        segment.reverse,
                    ));
                }
            }
            edits.sync_trim_bounds();
            inserted = Some(index);
        });
        if let Some(index) = inserted {
            self.set_editor_selection(EditorSelection::Segment(index));
            self.editor.inspector_tab = InspectorTab::General;
        }
        self.sync_editor_text_buffer();
        if !primary
            && self.connection == Connection::Ready
            && !self.editor.extra_sources.contains_key(&clip_id)
        {
            self.send(Action::PrepareEditorSource(clip_id), None);
        }
    }

    /// Resolves a library clip drop onto free video space without splitting existing clips.
    pub(crate) fn editor_clip_drop_time_for(&self, duration: f64, raw_time: f64) -> f64 {
        let Some(edits) = &self.edits else {
            return clean_drop_time(if raw_time.is_finite() { raw_time.max(0.0) } else { 0.0 });
        };
        let intervals = span_intervals(edits);
        let view = self.editor_view_duration().max(0.1);
        let threshold = (view * 0.008).clamp(0.02, 0.4);
        free_drop_start(&intervals, duration, raw_time, threshold)
    }

    /// Edits the timeline insertion marker while a media-panel clip is dragged over it.
    pub fn editor_set_clip_drop_time(&mut self, time: Option<f64>) {
        let time = time.filter(|time| time.is_finite()).map(|time| time.max(0.0));
        self.editor.clip_drop_time = time;
    }

    /// Completes a media-panel clip drag dropped onto the timeline.
    pub fn editor_drop_timeline_clip(&mut self, drag: &TimelineClipDrag, at: f64) {
        self.editor.clip_drop_time = None;
        let at = if at.is_finite() { at.max(0.0) } else { 0.0 };
        if let Some(clip) = self.clips.iter().find(|clip| clip.clip_id == drag.clip_id).cloned() {
            self.editor_add_library_clip_at(&clip, Some(at));
        }
    }

    pub fn editor_select_segment(&mut self, index: usize) {
        self.set_editor_selection(EditorSelection::Segment(index));
        self.editor.inspector_tab = InspectorTab::General;
    }

    // ── detached audio clips ───────────────────────────────────────────────

    fn audio_source_streams(&self, source: u16) -> Vec<u32> {
        if source == 0 {
            return self
                .prepared
                .as_ref()
                .map(|clip| clip.tracks.iter().map(|track| track.stream_index).collect())
                .unwrap_or_default();
        }
        let Some(edits) = &self.edits else { return Vec::new() };
        let Some(clip_id) = edits.sources.get(usize::from(source) - 1) else {
            return Vec::new();
        };
        self.editor
            .extra_sources
            .get(clip_id)
            .map(|clip| clip.tracks.iter().map(|track| track.stream_index).collect())
            .unwrap_or_default()
    }

    fn audio_source_duration(&self, source: u16, stream_index: u32) -> f64 {
        audio_track_for(self, source, stream_index)
            .map(|track| track.duration_seconds)
            .unwrap_or_else(|| self.editor_source_duration_of(source))
            .max(MIN_TRIM_SECONDS)
    }

    /// Medal-style Detach Audio: turns the linked audio tracks into independent timeline clips.
    pub fn editor_detach_audio(&mut self) {
        let Some(edits) = self.edits.clone() else { return };
        if edits.audio_detached {
            return;
        }
        let spans = edits.spans();
        let mut clips = Vec::new();
        let mut cursor = 0.0;
        for (span_index, span) in spans.iter().enumerate() {
            cursor += span.gap_before.max(0.0);
            let start = cursor;
            let length = span.length();
            cursor += length;
            if span.is_freeze() || length <= 1e-6 {
                continue;
            }
            let transition_in = laqtah_contract::transition_fade_in(&spans, span_index) as f32;
            let transition_out = laqtah_contract::transition_fade_out(&spans, span_index) as f32;
            for stream_index in self.audio_source_streams(span.source) {
                let id = format!(
                    "audio-{span_index}-{stream_index}-{}",
                    laqtah_storage::storage::new_clip_id()
                );
                let mut clip = AudioClip::new(
                    id,
                    span.source,
                    stream_index,
                    start,
                    span.start,
                    span.end,
                    span.speed,
                    span.reverse,
                );
                clip.volume = span.volume;
                clip.fade_in = span.fade_in;
                clip.fade_out = span.fade_out;
                clip.transition_fade_in = transition_in;
                clip.transition_fade_out = transition_out;
                clips.push(clip);
            }
        }
        self.change_edits(move |edits| {
            edits.audio_detached = true;
            edits.audio_clips = clips;
        });
    }

    /// Returns detached audio to linked mode, mirroring the video spans again.
    pub fn editor_relink_audio(&mut self) {
        if !self.edits.as_ref().is_some_and(|edits| edits.audio_detached) {
            return;
        }
        self.change_edits(|edits| {
            edits.audio_detached = false;
            edits.audio_clips.clear();
            clamp_texts_and_markers(edits);
        });
        if matches!(&self.editor.selection, EditorSelection::AudioClip(_)) {
            self.set_editor_selection(EditorSelection::None);
        }
    }

    pub fn editor_select_audio_clip(&mut self, id: String) {
        self.set_editor_selection(EditorSelection::AudioClip(id));
        self.editor.inspector_tab = InspectorTab::General;
    }

    pub fn editor_begin_audio_drag(&mut self, id: &str, edge: AudioDragEdge) {
        self.set_editor_selection(EditorSelection::AudioClip(id.to_string()));
        if let Some(preview) = &self.preview
            && preview.playing()
        {
            preview.pause();
        }
        self.editor.timeline_view = self.editor_view_duration();
        self.editor.drag_view = self.editor.timeline_view;
        self.editor.snap_time = None;
        self.editor.snap_x = None;
        self.editor.snap_y = None;
        self.editor.drag_audio = Some(AudioDrag { id: id.to_string(), edge });
        self.editor.drag_origin = self.edits.clone();
    }

    pub fn editor_drag_audio(&mut self, id: &str, edge: AudioDragEdge, delta_seconds: f64) {
        if !delta_seconds.is_finite() {
            return;
        }
        let Some(origin) = self.editor.drag_origin.clone() else { return };
        let Some(base) = origin.audio_clips.iter().find(|clip| clip.id == id).cloned() else {
            return;
        };
        let Some(base_index) = origin.audio_clips.iter().position(|clip| clip.id == id) else {
            return;
        };
        let speed = if base.speed.is_finite() && base.speed > 0.0 { base.speed } else { 1.0 };
        let source_duration =
            self.audio_source_duration(base.source, base.stream_index).max(base.source_end);
        let view = self.editor.timeline_view.max(0.1);
        let threshold = (view * 0.008).clamp(0.02, 0.4);
        let playhead = self.playhead();
        let mut prev_end = 0.0_f64;
        let mut next_start = f64::INFINITY;
        let mut has_prev = false;
        let mut has_next = false;
        for other in &origin.audio_clips {
            if other.id == base.id
                || other.source != base.source
                || other.stream_index != base.stream_index
            {
                continue;
            }
            if other.end <= base.start + 1e-6 {
                prev_end = if has_prev { prev_end.max(other.end) } else { other.end };
                has_prev = true;
            } else if other.start >= base.end - 1e-6 {
                next_start = if has_next { next_start.min(other.start) } else { other.start };
                has_next = true;
            }
        }
        let snap = |value: f64, candidates: &[(f64, f64)]| -> (f64, Option<f64>) {
            for &(candidate, guide) in candidates {
                if (candidate - value).abs() <= threshold {
                    return (candidate, Some(guide));
                }
            }
            (value, None)
        };
        let mut updated = base.clone();
        let snapped_time;
        match edge {
            AudioDragEdge::Move => {
                let duration = base.duration();
                let min_start = if has_prev { prev_end.max(0.0) } else { 0.0 };
                let max_start = if has_next {
                    (next_start - duration).max(min_start)
                } else {
                    min_start + 86_400.0
                };
                let mut candidates = vec![(0.0, 0.0), (playhead, playhead)];
                if has_prev {
                    candidates.push((prev_end, prev_end));
                }
                if has_next {
                    candidates.push((next_start - duration, next_start));
                }
                candidates.push((playhead - duration, playhead));
                let (snapped, guide) = snap(base.start + delta_seconds, &candidates);
                let new_start = snapped.clamp(min_start, max_start);
                snapped_time = if (new_start - snapped).abs() < 1e-6 { guide } else { None };
                updated.start = new_start;
                updated.end = new_start + duration;
                updated.sync_end();
            }
            AudioDragEdge::Start => {
                let min_start = if has_prev { prev_end.max(0.0) } else { 0.0 };
                let source_max_duration = if base.reverse {
                    (source_duration - base.source_start).max(0.0) / speed
                } else {
                    base.source_end.max(0.0) / speed
                };
                let max_duration = source_max_duration
                    .min((base.end - min_start).max(MIN_TRIM_SECONDS))
                    .max(MIN_TRIM_SECONDS);
                let upper_start = base.end - MIN_TRIM_SECONDS;
                let lower_start = min_start.max(base.end - max_duration).min(upper_start);
                let mut candidates = vec![(0.0, 0.0), (playhead, playhead)];
                if has_prev {
                    candidates.push((prev_end, prev_end));
                }
                let (snapped, guide) = snap(base.start + delta_seconds, &candidates);
                let new_start = snapped.clamp(lower_start, upper_start);
                let new_duration = base.end - new_start;
                snapped_time = if (new_start - snapped).abs() < 1e-6 { guide } else { None };
                updated.start = new_start;
                updated.end = base.end;
                if base.reverse {
                    updated.source_start = base.source_start;
                    updated.source_end =
                        (base.source_start + new_duration * speed).min(source_duration);
                } else {
                    updated.source_end = base.source_end;
                    updated.source_start = (base.source_end - new_duration * speed).max(0.0);
                }
                updated.sync_end();
            }
            AudioDragEdge::End => {
                let next_limit = if has_next { next_start } else { base.start + 86_400.0 };
                let source_max_duration = if base.reverse {
                    base.source_end.max(0.0) / speed
                } else {
                    (source_duration - base.source_start).max(0.0) / speed
                };
                let max_duration = source_max_duration
                    .min((next_limit - base.start).max(MIN_TRIM_SECONDS))
                    .max(MIN_TRIM_SECONDS);
                let lower_end = base.start + MIN_TRIM_SECONDS;
                let upper_end = base.start + max_duration;
                let mut candidates = vec![(playhead, playhead)];
                if has_next {
                    candidates.push((next_start, next_start));
                }
                let (snapped, guide) = snap(base.end + delta_seconds, &candidates);
                let new_end = snapped.clamp(lower_end, upper_end);
                let new_duration = new_end - base.start;
                snapped_time = if (new_end - snapped).abs() < 1e-6 { guide } else { None };
                updated.start = base.start;
                updated.end = new_end;
                if base.reverse {
                    updated.source_end = base.source_end;
                    updated.source_start = (base.source_end - new_duration * speed).max(0.0);
                } else {
                    updated.source_start = base.source_start;
                    updated.source_end =
                        (base.source_start + new_duration * speed).min(source_duration);
                }
                updated.sync_end();
            }
        }
        let mut next = origin;
        next.audio_clips[base_index] = updated;
        clamp_texts_and_markers(&mut next);
        self.editor.snap_time = snapped_time;
        self.editor_apply_live(next);
    }

    pub fn editor_split_audio_clip(&mut self, id: &str) {
        let at = self.playhead();
        self.change_edits(|edits| {
            let Some(index) = edits.audio_clips.iter().position(|clip| clip.id == id) else {
                return;
            };
            let base = edits.audio_clips[index].clone();
            if at <= base.start + MIN_TRIM_SECONDS || at >= base.end - MIN_TRIM_SECONDS {
                return;
            }
            let right_id = format!("audio-{}", laqtah_storage::storage::new_clip_id());
            let Some((left, right)) = split_audio_clip_at(&base, at, at, right_id) else {
                return;
            };
            edits.audio_clips[index] = left;
            edits.audio_clips.push(right);
        });
    }

    pub fn editor_delete_audio_clip(&mut self, id: &str) {
        let Some(edits) = &self.edits else { return };
        if !edits.audio_clips.iter().any(|clip| clip.id == id) {
            return;
        }
        self.change_edits(|edits| {
            edits.audio_clips.retain(|clip| clip.id != id);
            clamp_texts_and_markers(edits);
        });
        if matches!(&self.editor.selection, EditorSelection::AudioClip(selected) if selected.as_str() == id)
        {
            self.set_editor_selection(EditorSelection::None);
        }
    }

    pub fn editor_ripple_delete_audio_clip(&mut self, id: &str) {
        let Some(edits) = &self.edits else { return };
        let Some(removed) = edits.audio_clips.iter().find(|clip| clip.id == id).cloned() else {
            return;
        };
        let removed_length = removed.duration();
        self.change_edits(move |edits| {
            edits.audio_clips.retain(|clip| clip.id != removed.id);
            for clip in &mut edits.audio_clips {
                if clip.source == removed.source
                    && clip.stream_index == removed.stream_index
                    && clip.start >= removed.end - 1e-6
                {
                    let length = clip.duration();
                    clip.start = (clip.start - removed_length).max(0.0);
                    clip.end = clip.start + length;
                    clip.sync_end();
                }
            }
            clamp_texts_and_markers(edits);
        });
        if matches!(&self.editor.selection, EditorSelection::AudioClip(selected) if selected.as_str() == id)
        {
            self.set_editor_selection(EditorSelection::None);
        }
    }

    /// Edits one detached audio clip's model fields with audio-bound clamping. `done` commits
    /// undo history and persistence once a slider drag completes.
    pub fn editor_edit_audio_clip_live(
        &mut self,
        id: &str,
        edit: impl FnOnce(&mut AudioClip),
        done: bool,
    ) {
        let id = id.to_string();
        self.editor_live_change(done, move |edits| {
            if let Some(clip) = edits.audio_clips.iter_mut().find(|clip| clip.id == id) {
                edit(clip);
                clip.volume =
                    if clip.volume.is_finite() { clip.volume.clamp(0.0, 2.0) } else { 1.0 };
                clip.fade_in =
                    if clip.fade_in.is_finite() { clip.fade_in.clamp(0.0, 10.0) } else { 0.0 };
                clip.fade_out =
                    if clip.fade_out.is_finite() { clip.fade_out.clamp(0.0, 10.0) } else { 0.0 };
            }
        });
    }

    pub fn editor_edit_audio_clip(&mut self, id: &str, edit: impl FnOnce(&mut AudioClip)) {
        self.editor_edit_audio_clip_live(id, edit, true);
    }

    pub fn editor_set_audio_clip_volume_live(&mut self, id: &str, volume: f32, done: bool) {
        let volume = if volume.is_finite() { volume.clamp(0.0, 2.0) } else { 1.0 };
        self.editor_edit_audio_clip_live(id, move |clip| clip.volume = volume, done);
    }

    pub fn editor_set_audio_clip_volume(&mut self, id: &str, volume: f32) {
        self.editor_set_audio_clip_volume_live(id, volume, true);
    }

    pub fn editor_set_audio_clip_fade_in_live(&mut self, id: &str, seconds: f64, done: bool) {
        let seconds = if seconds.is_finite() { seconds.clamp(0.0, 10.0) as f32 } else { 0.0 };
        self.editor_edit_audio_clip_live(id, move |clip| clip.fade_in = seconds, done);
    }

    pub fn editor_set_audio_clip_fade_in(&mut self, id: &str, seconds: f64) {
        self.editor_set_audio_clip_fade_in_live(id, seconds, true);
    }

    pub fn editor_set_audio_clip_fade_out_live(&mut self, id: &str, seconds: f64, done: bool) {
        let seconds = if seconds.is_finite() { seconds.clamp(0.0, 10.0) as f32 } else { 0.0 };
        self.editor_edit_audio_clip_live(id, move |clip| clip.fade_out = seconds, done);
    }

    pub fn editor_set_audio_clip_fade_out(&mut self, id: &str, seconds: f64) {
        self.editor_set_audio_clip_fade_out_live(id, seconds, true);
    }

    // ── audio tracks ───────────────────────────────────────────────────────

    /// Toggles one recorded track's mute state in preview and export.
    pub fn editor_toggle_track_mute(&mut self, stream_index: u32) {
        self.change_edits(|edits| {
            if let Some(track) =
                edits.tracks.iter_mut().find(|track| track.stream_index == stream_index)
            {
                track.muted = !track.muted;
            }
        });
    }

    /// Sets one recorded track's base gain live while a slider is dragged.
    pub fn editor_set_track_volume_live(&mut self, stream_index: u32, volume: f32, done: bool) {
        let volume = if volume.is_finite() { volume.clamp(0.0, 2.0) } else { 1.0 };
        self.editor_live_change(done, move |edits| {
            if let Some(track) =
                edits.tracks.iter_mut().find(|track| track.stream_index == stream_index)
            {
                track.volume = volume;
            }
        });
    }

    pub fn editor_set_track_volume(&mut self, stream_index: u32, volume: f32) {
        self.editor_set_track_volume_live(stream_index, volume, true);
    }

    /// Switches one recorded track between stereo and mono downmix.
    pub fn editor_set_track_mono(&mut self, stream_index: u32, mono: bool) {
        self.change_edits(move |edits| {
            if let Some(track) =
                edits.tracks.iter_mut().find(|track| track.stream_index == stream_index)
            {
                track.mono = mono;
            }
        });
    }

    /// Adds or refreshes a track automation key at the playhead. New keys start from the
    /// envelope's current value so adding one does not jump the mix.
    pub fn editor_add_track_keyframe(&mut self, stream_index: u32) {
        let playhead = self.playhead();
        self.change_edits(move |edits| {
            let total = edits.duration().max(0.0);
            let at = playhead.clamp(0.0, total);
            if let Some(track) =
                edits.tracks.iter_mut().find(|track| track.stream_index == stream_index)
            {
                let current = laqtah_contract::audio_keyframe_gain(&track.keyframes, at);
                if let Some(existing) =
                    track.keyframes.iter_mut().find(|key| (key.at - at).abs() < 0.08)
                {
                    existing.at = at;
                    existing.volume = current;
                } else {
                    track.keyframes.push(AudioKeyframe { at, volume: current });
                }
                sanitize_track_keys(track);
            }
        });
    }

    /// Sets one automation key's multiplier live while its slider is dragged.
    pub fn editor_set_track_keyframe_volume_live(
        &mut self,
        stream_index: u32,
        key_index: usize,
        volume: f32,
        done: bool,
    ) {
        let volume = if volume.is_finite() { volume.clamp(0.0, 2.0) } else { 1.0 };
        self.editor_live_change(done, move |edits| {
            if let Some(track) =
                edits.tracks.iter_mut().find(|track| track.stream_index == stream_index)
                && let Some(key) = track.keyframes.get_mut(key_index)
            {
                key.volume = volume;
            }
        });
    }

    pub fn editor_remove_track_keyframe(&mut self, stream_index: u32, key_index: usize) {
        self.change_edits(move |edits| {
            if let Some(track) =
                edits.tracks.iter_mut().find(|track| track.stream_index == stream_index)
                && key_index < track.keyframes.len()
            {
                track.keyframes.remove(key_index);
            }
        });
    }

    pub fn editor_clear_track_keyframes(&mut self, stream_index: u32) {
        self.change_edits(move |edits| {
            if let Some(track) =
                edits.tracks.iter_mut().find(|track| track.stream_index == stream_index)
            {
                track.keyframes.clear();
            }
        });
    }

    // ── clip settings and transitions ─────────────────────────────────────

    pub fn editor_set_fade_in(&mut self, seconds: f64) {
        let seconds = if seconds.is_finite() { seconds.clamp(0.0, 10.0) as f32 } else { 0.0 };
        self.change_edits(|edits| edits.settings.fade_in = seconds);
    }

    pub fn editor_set_fade_out(&mut self, seconds: f64) {
        let seconds = if seconds.is_finite() { seconds.clamp(0.0, 10.0) as f32 } else { 0.0 };
        self.change_edits(|edits| edits.settings.fade_out = seconds);
    }

    pub fn editor_set_colour_preset(&mut self, colour: ColourAdjust) {
        self.change_edits(|edits| edits.settings.colour = colour);
    }

    pub fn editor_set_caption_style(&mut self, style: CaptionStyle) {
        self.change_edits(|edits| edits.settings.caption_style = style);
    }

    pub fn editor_set_colour(&mut self, edit: impl FnOnce(&mut ColourAdjust) + Copy) {
        self.change_edits(|edits| {
            let mut colour = edits.settings.colour;
            edit(&mut colour);
            colour.brightness = colour.brightness.clamp(-1.0, 1.0);
            colour.contrast = colour.contrast.clamp(-1.0, 1.0);
            colour.saturation = colour.saturation.clamp(0.0, 2.0);
            edits.settings.colour = colour;
        });
    }

    pub fn editor_set_aspect(&mut self, aspect: FrameAspect) {
        self.change_edits(|edits| edits.settings.aspect = aspect);
    }

    pub fn editor_set_background_blur(&mut self, enabled: bool) {
        self.change_edits(|edits| edits.settings.background_blur = enabled);
    }

    pub fn editor_set_segment_transition(&mut self, index: usize, transition: TransitionKind) {
        self.change_edits(|edits| {
            ensure_segments(edits);
            if let Some(span) = edits.segments.get_mut(index) {
                span.transition = transition;
            }
        });
    }

    pub fn editor_set_segment_transition_seconds_live(
        &mut self,
        index: usize,
        seconds: f64,
        done: bool,
    ) {
        let seconds = if seconds.is_finite() { seconds.clamp(0.1, 3.0) } else { 0.5 };
        self.editor_live_change(done, move |edits| {
            ensure_segments(edits);
            if let Some(span) = edits.segments.get_mut(index) {
                span.transition_seconds = seconds;
            }
        });
    }

    pub fn editor_set_segment_transition_seconds(&mut self, index: usize, seconds: f64) {
        self.editor_set_segment_transition_seconds_live(index, seconds, true);
    }

    /// Sets a span's playback speed. `0.0` freezes the span on one frame.
    pub fn editor_set_segment_speed(&mut self, index: usize, speed: f64) {
        let speed = if !speed.is_finite() {
            1.0
        } else if speed <= 0.0 {
            0.0
        } else {
            speed.clamp(0.1, 8.0)
        };
        self.change_edits(|edits| {
            ensure_segments(edits);
            if let Some(span) = edits.segments.get_mut(index) {
                span.speed = speed;
            }
            clamp_texts_and_markers(edits);
        });
    }

    pub fn editor_set_segment_reverse(&mut self, index: usize, reverse: bool) {
        self.change_edits(|edits| {
            ensure_segments(edits);
            if let Some(span) = edits.segments.get_mut(index) {
                span.reverse = reverse;
            }
        });
    }

    pub fn editor_set_segment_freeze(&mut self, index: usize, freeze: bool) {
        self.change_edits(|edits| {
            ensure_segments(edits);
            if let Some(span) = edits.segments.get_mut(index) {
                if freeze {
                    span.speed = 0.0;
                } else if span.is_freeze() {
                    span.speed = 1.0;
                }
            }
            clamp_texts_and_markers(edits);
        });
    }

    /// Replaces a span's picture transform after clamping it to valid bounds.
    pub fn editor_set_segment_transform(&mut self, index: usize, mut transform: VideoTransform) {
        sanitize_transform(&mut transform);
        self.change_edits(|edits| {
            ensure_segments(edits);
            if let Some(span) = edits.segments.get_mut(index) {
                span.transform = transform;
            }
        });
    }

    pub fn editor_set_segment_scale_live(&mut self, index: usize, scale: f32, done: bool) {
        let scale = if scale.is_finite() { scale.clamp(0.1, 8.0) } else { 1.0 };
        self.editor_live_change(done, |edits| {
            ensure_segments(edits);
            if let Some(span) = edits.segments.get_mut(index) {
                span.transform.scale = scale;
            }
        });
    }

    pub fn editor_set_segment_scale(&mut self, index: usize, scale: f32) {
        self.editor_set_segment_scale_live(index, scale, true);
    }

    pub fn editor_set_segment_offset_live(
        &mut self,
        index: usize,
        offset_x: f32,
        offset_y: f32,
        done: bool,
    ) {
        let offset_x = if offset_x.is_finite() { offset_x.clamp(-0.5, 0.5) } else { 0.0 };
        let offset_y = if offset_y.is_finite() { offset_y.clamp(-0.5, 0.5) } else { 0.0 };
        self.editor_live_change(done, |edits| {
            ensure_segments(edits);
            if let Some(span) = edits.segments.get_mut(index) {
                span.transform.offset_x = offset_x;
                span.transform.offset_y = offset_y;
            }
        });
    }

    pub fn editor_set_segment_offset(&mut self, index: usize, offset_x: f32, offset_y: f32) {
        self.editor_set_segment_offset_live(index, offset_x, offset_y, true);
    }

    pub fn editor_set_segment_rotation_live(&mut self, index: usize, degrees: f32, done: bool) {
        let rotation = if degrees.is_finite() { normalize_degrees(degrees) } else { 0.0 };
        self.editor_live_change(done, |edits| {
            ensure_segments(edits);
            if let Some(span) = edits.segments.get_mut(index) {
                span.transform.rotation = rotation;
            }
        });
    }

    pub fn editor_set_segment_rotation(&mut self, index: usize, degrees: f32) {
        self.editor_set_segment_rotation_live(index, degrees, true);
    }

    pub fn editor_reset_segment_transform(&mut self, index: usize) {
        self.editor_set_segment_transform(index, VideoTransform::default());
    }

    /// Fits the whole source picture back inside the frame, centred and upright.
    pub fn editor_fit_segment(&mut self, index: usize) {
        self.editor_reset_segment_transform(index);
    }

    /// Scales the picture up so it covers the output frame, cropping the overflowing edges.
    pub fn editor_fill_segment(&mut self, index: usize) {
        let Some(edits) = &self.edits else { return };
        let spans = edits.spans();
        let Some(span) = spans.get(index) else { return };
        let source_aspect = self.segment_source_aspect(span.source);
        let frame_aspect = edits
            .settings
            .aspect
            .ratio()
            .or_else(|| {
                self.prepared.as_ref().and_then(|clip| {
                    (clip.width > 0 && clip.height > 0)
                        .then_some(clip.width as f32 / clip.height as f32)
                })
            })
            .unwrap_or(16.0 / 9.0)
            .clamp(0.3, 4.0);
        let scale = if source_aspect > frame_aspect {
            source_aspect / frame_aspect
        } else {
            frame_aspect / source_aspect
        };
        let transform = VideoTransform {
            scale: scale.clamp(0.1, 8.0),
            offset_x: 0.0,
            offset_y: 0.0,
            rotation: 0.0,
        };
        self.editor_set_segment_transform(index, transform);
    }

    fn segment_source_aspect(&self, source: u16) -> f32 {
        let clip = if source == 0 {
            self.prepared.as_ref()
        } else {
            self.edits
                .as_ref()
                .and_then(|edits| edits.sources.get(usize::from(source) - 1))
                .and_then(|clip_id| self.editor.extra_sources.get(clip_id))
        };
        clip.filter(|clip| clip.width > 0 && clip.height > 0)
            .map(|clip| clip.width as f32 / clip.height as f32)
            .unwrap_or(16.0 / 9.0)
    }

    pub fn editor_set_segment_volume_live(&mut self, index: usize, volume: f32, done: bool) {
        let volume = if volume.is_finite() { volume.clamp(0.0, 2.0) } else { 1.0 };
        self.editor_live_change(done, |edits| {
            ensure_segments(edits);
            if let Some(span) = edits.segments.get_mut(index) {
                span.volume = volume;
            }
        });
    }

    pub fn editor_set_segment_volume(&mut self, index: usize, volume: f32) {
        self.editor_set_segment_volume_live(index, volume, true);
    }

    pub fn editor_set_segment_fade_in_live(&mut self, index: usize, seconds: f64, done: bool) {
        let seconds = if seconds.is_finite() { seconds.clamp(0.0, 10.0) as f32 } else { 0.0 };
        self.editor_live_change(done, |edits| {
            ensure_segments(edits);
            if let Some(span) = edits.segments.get_mut(index) {
                span.fade_in = seconds;
            }
        });
    }

    pub fn editor_set_segment_fade_in(&mut self, index: usize, seconds: f64) {
        self.editor_set_segment_fade_in_live(index, seconds, true);
    }

    pub fn editor_set_segment_fade_out_live(&mut self, index: usize, seconds: f64, done: bool) {
        let seconds = if seconds.is_finite() { seconds.clamp(0.0, 10.0) as f32 } else { 0.0 };
        self.editor_live_change(done, |edits| {
            ensure_segments(edits);
            if let Some(span) = edits.segments.get_mut(index) {
                span.fade_out = seconds;
            }
        });
    }

    pub fn editor_set_segment_fade_out(&mut self, index: usize, seconds: f64) {
        self.editor_set_segment_fade_out_live(index, seconds, true);
    }

    /// Splits the span under the playhead and inserts a freeze frame of `requested` seconds at
    /// the cut. The freeze duration is clamped to the source clip's length; the held frame is
    /// the frame at the playhead. Later overlays and markers shift right with the timeline.
    pub fn editor_insert_freeze(&mut self, requested: f64) {
        let Some(edits) = self.edits.clone() else { return };
        let requested = if requested.is_finite() { requested.clamp(0.05, 10.0) } else { 1.0 };
        let playhead = self.playhead().clamp(0.0, edits.duration().max(0.0));
        let spans = edits.spans();
        let mut cursor = 0.0;
        let mut found = None;
        for (index, span) in spans.iter().enumerate() {
            cursor += span.gap_before.max(0.0);
            let start = cursor;
            let length = span.length();
            let end = start + length;
            if (start - 1e-6..=end + 1e-6).contains(&playhead) && length > 1e-4 {
                found = Some((index, *span, start, length));
                break;
            }
            cursor = end;
        }
        let Some((index, span, timeline_start, span_length)) = found else {
            self.notice =
                Some(Notice::info("Move the playhead over a video span to insert a freeze frame."));
            return;
        };
        if span.is_freeze() {
            self.notice = Some(Notice::info("This span is already a freeze frame."));
            return;
        }
        let source_duration = self.editor_source_duration_of(span.source).max(span.end).max(0.03);
        let requested_length = requested.min(source_duration).max(0.03);
        let local = (playhead - timeline_start).clamp(0.0, span_length);
        let cut = span.source_at(local).clamp(0.0, source_duration);
        let (start, end, reverse) = if cut + requested_length <= source_duration + 1e-9 {
            (cut, (cut + requested_length).min(source_duration), false)
        } else if cut - requested_length >= -1e-9 {
            ((cut - requested_length).max(0.0), cut, true)
        } else if cut < source_duration / 2.0 {
            (cut, (cut + requested_length).min(source_duration), false)
        } else {
            ((cut - requested_length).max(0.0), cut, true)
        };
        let freeze_length = (end - start).max(0.03);
        let was_clamped = freeze_length + 1e-6 < requested;
        let mut freeze = EditSegment::new(start, end);
        freeze.source = span.source;
        freeze.speed = 0.0;
        freeze.reverse = reverse;
        freeze.transform = span.transform;
        freeze.volume = span.volume;
        freeze.fade_in = span.fade_in;
        freeze.fade_out = span.fade_out;
        freeze.transition = TransitionKind::None;
        freeze.transition_seconds = span.transition_seconds;
        let insert_time = timeline_start + local;
        let split_middle = local > MIN_TRIM_SECONDS && local < span_length - MIN_TRIM_SECONDS;
        let origin = edits.clone();
        let mut next = edits;
        ensure_segments(&mut next);
        if index >= next.segments.len() {
            return;
        }
        let freeze_index = if split_middle {
            if span.reverse {
                let first = EditSegment {
                    start: cut,
                    end: span.end,
                    transition: TransitionKind::None,
                    ..span
                };
                let second = EditSegment {
                    start: span.start,
                    end: cut,
                    gap_before: 0.0,
                    transition: span.transition,
                    transition_seconds: span.transition_seconds,
                    ..span
                };
                next.segments[index] = first;
                next.segments.insert(index + 1, freeze);
                next.segments.insert(index + 2, second);
            } else {
                let first = EditSegment { end: cut, transition: TransitionKind::None, ..span };
                let second = EditSegment { start: cut, gap_before: 0.0, ..span };
                next.segments[index] = first;
                next.segments.insert(index + 1, freeze);
                next.segments.insert(index + 2, second);
            }
            index + 1
        } else if local <= MIN_TRIM_SECONDS {
            freeze.gap_before = span.gap_before.max(0.0);
            next.segments[index].gap_before = 0.0;
            next.segments.insert(index, freeze);
            index
        } else {
            next.segments[index].transition = TransitionKind::None;
            let transition = span.transition;
            let transition_seconds = span.transition_seconds;
            freeze.gap_before = 0.0;
            freeze.transition = transition;
            freeze.transition_seconds = transition_seconds;
            next.segments.insert(index + 1, freeze);
            index + 1
        };
        ripple_after_insert(&mut next, insert_time, freeze_length);
        next.sync_trim_bounds();
        clamp_texts_and_markers(&mut next);
        self.history.record(&origin);
        self.apply_edits(next);
        self.set_editor_selection(EditorSelection::Segment(freeze_index));
        self.notice = Some(if was_clamped {
            Notice::info(format!("Freeze clamped to {freeze_length:.1} s to fit the source clip."))
        } else {
            Notice::info(format!("Inserted a {freeze_length:.1} s freeze frame at the playhead."))
        });
    }

    fn editor_source_duration_of(&self, source: u16) -> f64 {
        if source == 0 {
            return self.prepared.as_ref().map_or(0.0, |clip| clip.duration_seconds);
        }
        let Some(edits) = &self.edits else { return 0.0 };
        let Some(clip_id) = edits.sources.get(usize::from(source) - 1) else { return 0.0 };
        self.editor
            .extra_sources
            .get(clip_id)
            .map(|clip| clip.duration_seconds)
            .or_else(|| {
                self.clips
                    .iter()
                    .find(|clip| &clip.clip_id == clip_id)
                    .map(|clip| clip.duration_seconds)
            })
            .unwrap_or(0.0)
    }

    // ── drag gestures ──────────────────────────────────────────────────────

    pub fn editor_begin_drag(&mut self) {
        self.editor.snap_x = None;
        self.editor.snap_y = None;
        self.editor.drag_origin = self.edits.clone();
    }

    /// Updates the edits during a gesture without touching undo history or disk.
    fn editor_apply_live(&mut self, mut next: EditModel) {
        if let Some(current) = &self.edits {
            next.version = current.version.saturating_add(1);
        }
        self.edits = Some(next);
        self.update_preview_mix();
    }

    /// Finishes a drag gesture, recording one undo entry when anything changed.
    pub fn editor_commit_drag(&mut self) {
        let Some(origin) = self.editor.drag_origin.take() else { return };
        let restore_playhead = self.editor.drag_playhead.take();
        self.editor.drag_segment = None;
        self.editor.drag_clip = None;
        self.editor.drag_audio = None;
        let invalid_overlay = std::mem::take(&mut self.editor.overlay_drag_invalid);
        self.editor.snap_time = None;
        self.editor.snap_x = None;
        self.editor.snap_y = None;
        self.editor.drag_view = 0.0;
        if invalid_overlay {
            self.editor_apply_live(origin);
            self.editor.timeline_view = self.editor_workspace_duration();
            if let Some(playhead) = restore_playhead {
                self.editor_show_frame(playhead);
            }
            return;
        }
        let Some(current) = self.edits.clone() else { return };
        if same_edit_content(&current, &origin) {
            self.edits = Some(origin);
            self.update_preview_mix();
        } else {
            self.history.record(&origin);
            self.apply_edits(current);
            self.clamp_editor_selection();
        }
        self.editor.timeline_view = self.editor_workspace_duration();
        if let Some(playhead) = restore_playhead {
            self.editor_show_frame(playhead);
        }
    }

    /// Cancels a drag gesture and restores the edits from before it started.
    pub fn editor_cancel_drag(&mut self) {
        let restore_playhead = self.editor.drag_playhead.take();
        self.editor.drag_segment = None;
        self.editor.drag_clip = None;
        self.editor.drag_audio = None;
        self.editor.overlay_drag_invalid = false;
        self.editor.snap_time = None;
        self.editor.snap_x = None;
        self.editor.snap_y = None;
        self.editor.drag_view = 0.0;
        if let Some(origin) = self.editor.drag_origin.take() {
            self.editor_apply_live(origin);
        }
        self.editor.timeline_view = self.editor_workspace_duration();
        if let Some(playhead) = restore_playhead {
            self.editor_show_frame(playhead);
        }
    }

    fn clamp_editor_selection(&mut self) {
        clamp_selection(self);
    }

    pub fn editor_close_gap(&mut self, index: usize) {
        self.change_edits(|edits| {
            close_gap_in(edits, index);
        });
    }

    pub fn editor_close_all_gaps(&mut self) {
        self.change_edits(|edits| {
            for index in 0..edits.segments.len() {
                close_gap_in(edits, index);
            }
        });
    }

    // ── preview transform gestures and keyboard precision ──────────────────

    pub fn editor_begin_segment_transform_drag(&mut self, index: usize) {
        self.set_editor_selection(EditorSelection::Segment(index));
        self.editor.snap_x = None;
        self.editor.snap_y = None;
        self.editor.drag_origin = self.edits.clone();
    }

    /// Moves a selected span's picture transform by a normalized frame delta.
    pub fn editor_drag_segment_transform_move(&mut self, index: usize, dx: f32, dy: f32) {
        let Some(origin) = self.editor.drag_origin.clone() else { return };
        let Some(base) = origin.spans().get(index).copied() else { return };
        let (center_x, guide_x) = snap_axis(0.5 + base.transform.offset_x + dx, 0.0, 1.0);
        let (center_y, guide_y) = snap_axis(0.5 + base.transform.offset_y + dy, 0.0, 1.0);
        let mut next = origin;
        ensure_segments(&mut next);
        let Some(span) = next.segments.get_mut(index) else { return };
        span.transform.offset_x = (center_x - 0.5).clamp(-0.5, 0.5);
        span.transform.offset_y = (center_y - 0.5).clamp(-0.5, 0.5);
        self.editor.snap_x = guide_x;
        self.editor.snap_y = guide_y;
        self.editor_apply_live(next);
    }

    /// Scales a span's picture by dragging a preview handle. `dx`/`dy`, `base_w`/`base_h` and
    /// `frame_w`/`frame_h` are in preview points; `base_w`/`base_h` are the unscaled fitted
    /// foreground size and `handle_x`/`handle_y` are -1, 0 or 1 for the dragged edge/corner.
    #[allow(clippy::too_many_arguments)]
    pub fn editor_drag_segment_transform_scale(
        &mut self,
        index: usize,
        handle_x: f32,
        handle_y: f32,
        dx: f32,
        dy: f32,
        base_w: f32,
        base_h: f32,
        frame_w: f32,
        frame_h: f32,
    ) {
        let Some(origin) = self.editor.drag_origin.clone() else { return };
        let Some(base) = origin.spans().get(index).copied() else { return };
        let frame_w = frame_w.max(1.0);
        let frame_h = frame_h.max(1.0);
        let base_w = base_w.max(1.0);
        let base_h = base_h.max(1.0);
        let sx = handle_x;
        let sy = handle_y;
        let rotation = if base.transform.rotation.is_finite() {
            base.transform.rotation.to_radians()
        } else {
            0.0
        };
        let (sin, cos) = rotation.sin_cos();
        let local_dx = dx * cos + dy * sin;
        let local_dy = -dx * sin + dy * cos;
        let x_axis = sx != 0.0;
        let y_axis = sy != 0.0;
        let delta = if x_axis && y_axis {
            0.5 * (sx * local_dx / base_w + sy * local_dy / base_h)
        } else if x_axis {
            sx * local_dx / base_w
        } else if y_axis {
            sy * local_dy / base_h
        } else {
            0.0
        };
        let old_scale = if base.transform.scale.is_finite() {
            base.transform.scale.clamp(0.1, 8.0)
        } else {
            1.0
        };
        let mut new_scale = (old_scale + delta).clamp(0.1, 8.0);
        let change = new_scale - old_scale;
        let local_shift_x = sx * base_w * change * 0.5;
        let local_shift_y = sy * base_h * change * 0.5;
        let world_x = local_shift_x * cos - local_shift_y * sin;
        let world_y = local_shift_x * sin + local_shift_y * cos;
        let mut offset_x = base.transform.offset_x + world_x / frame_w;
        let mut offset_y = base.transform.offset_y + world_y / frame_h;
        let mut snap_x = None;
        let mut snap_y = None;
        if rotation.abs() < 1e-4 {
            if sx != 0.0 && base_w > 1e-4 {
                let box_w = base_w * new_scale / frame_w;
                let center_x = 0.5 + offset_x;
                let fixed = center_x - sx * box_w / 2.0;
                let edge = fixed + sx * box_w;
                if let Some(guide) = nearest_guide(edge) {
                    let target_box = sx * (guide - fixed);
                    let candidate_scale = target_box / (base_w / frame_w);
                    if target_box > 0.0 && (0.1..=8.0).contains(&candidate_scale) {
                        let actual_box = base_w * candidate_scale / frame_w;
                        if (fixed + sx * actual_box - guide).abs() <= 1e-4 {
                            new_scale = candidate_scale;
                            offset_x = (fixed + sx * actual_box / 2.0 - 0.5).clamp(-0.5, 0.5);
                            snap_x = Some(guide);
                        }
                    }
                }
            }
            if snap_x.is_none() && sy != 0.0 && base_h > 1e-4 {
                let box_h = base_h * new_scale / frame_h;
                let center_y = 0.5 + offset_y;
                let fixed = center_y - sy * box_h / 2.0;
                let edge = fixed + sy * box_h;
                if let Some(guide) = nearest_guide(edge) {
                    let target_box = sy * (guide - fixed);
                    let candidate_scale = target_box / (base_h / frame_h);
                    if target_box > 0.0 && (0.1..=8.0).contains(&candidate_scale) {
                        let actual_box = base_h * candidate_scale / frame_h;
                        if (fixed + sy * actual_box - guide).abs() <= 1e-4 {
                            new_scale = candidate_scale;
                            offset_y = (fixed + sy * actual_box / 2.0 - 0.5).clamp(-0.5, 0.5);
                            snap_y = Some(guide);
                        }
                    }
                }
            }
        }
        let mut next = origin;
        ensure_segments(&mut next);
        let Some(span) = next.segments.get_mut(index) else { return };
        span.transform.scale = new_scale;
        span.transform.offset_x = offset_x.clamp(-0.5, 0.5);
        span.transform.offset_y = offset_y.clamp(-0.5, 0.5);
        self.editor.snap_x = snap_x;
        self.editor.snap_y = snap_y;
        self.editor_apply_live(next);
    }

    /// Rotates a span's picture by dragging its rotation handle around the frame centre.
    pub fn editor_drag_segment_transform_rotate(
        &mut self,
        index: usize,
        dx: f32,
        dy: f32,
        radius: f32,
    ) {
        let Some(origin) = self.editor.drag_origin.clone() else { return };
        let Some(base) = origin.spans().get(index).copied() else { return };
        let radius = radius.max(1.0);
        let degrees =
            if base.transform.rotation.is_finite() { base.transform.rotation } else { 0.0 };
        let radians = degrees.to_radians();
        let (sin, cos) = radians.sin_cos();
        let vx = radius * sin + dx;
        let vy = -radius * cos + dy;
        let angle = vx.atan2(-vy);
        let mut delta = angle - radians;
        while delta > std::f32::consts::PI {
            delta -= std::f32::consts::TAU;
        }
        while delta < -std::f32::consts::PI {
            delta += std::f32::consts::TAU;
        }
        let rotation = normalize_degrees(degrees + delta.to_degrees());
        let mut next = origin;
        ensure_segments(&mut next);
        let Some(span) = next.segments.get_mut(index) else { return };
        span.transform.rotation = rotation;
        self.editor.snap_x = None;
        self.editor.snap_y = None;
        self.editor_apply_live(next);
    }

    /// Nudges the selected overlay or video transform with the keyboard. Returns whether a
    /// selection consumed the nudge.
    pub fn editor_nudge_selection(&mut self, dx: f32, dy: f32) -> bool {
        if !dx.is_finite() || !dy.is_finite() {
            return false;
        }
        match self.editor.selection.clone() {
            EditorSelection::Text(id) => {
                let playhead = self.playhead();
                self.editor.snap_x = None;
                self.editor.snap_y = None;
                self.change_edits(move |edits| {
                    let Some(text) = edits.texts.iter_mut().find(|text| text.id == id) else {
                        return;
                    };
                    if text.keyframes.is_empty() {
                        text.x = (text.x + dx).clamp(0.02, 0.98);
                        text.y = (text.y + dy).clamp(0.04, 0.96);
                    } else {
                        let length = (text.end - text.start).max(0.0);
                        let relative = (playhead - text.start).clamp(0.0, length);
                        let pose = text.pose_at(playhead);
                        let x = (pose.x + dx).clamp(0.02, 0.98);
                        let y = (pose.y + dy).clamp(0.04, 0.96);
                        if let Some(key) =
                            text.keyframes.iter_mut().find(|key| (key.at - relative).abs() < 0.12)
                        {
                            key.x = x;
                            key.y = y;
                        } else {
                            text.keyframes.push(TextKeyframe {
                                at: relative,
                                x,
                                y,
                                scale: pose.scale,
                                opacity: pose.opacity,
                            });
                            text.keyframes.sort_by(|a, b| {
                                a.at.partial_cmp(&b.at).unwrap_or(std::cmp::Ordering::Equal)
                            });
                        }
                    }
                });
                true
            }
            EditorSelection::Graphic(id) => {
                self.editor.snap_x = None;
                self.editor.snap_y = None;
                self.change_edits(move |edits| {
                    if let Some(graphic) = edits.graphics.iter_mut().find(|item| item.id == id) {
                        graphic.x = (graphic.x + dx).clamp(0.0, 1.0);
                        graphic.y = (graphic.y + dy).clamp(0.0, 1.0);
                    }
                });
                true
            }
            EditorSelection::Segment(index) => {
                let transformed = self
                    .edits
                    .as_ref()
                    .and_then(|edits| edits.spans().get(index).copied())
                    .is_some_and(|span| !span.transform.is_identity());
                if !transformed {
                    return false;
                }
                self.editor.snap_x = None;
                self.editor.snap_y = None;
                self.change_edits(move |edits| {
                    ensure_segments(edits);
                    if let Some(span) = edits.segments.get_mut(index) {
                        span.transform.offset_x = (span.transform.offset_x + dx).clamp(-0.5, 0.5);
                        span.transform.offset_y = (span.transform.offset_y + dy).clamp(-0.5, 0.5);
                    }
                });
                true
            }
            _ => false,
        }
    }

    /// Resets the selected overlay position or video transform (`0` shortcut).
    pub fn editor_reset_selected_transform(&mut self) -> bool {
        match self.editor.selection.clone() {
            EditorSelection::Segment(index) => {
                self.editor_reset_segment_transform(index);
                self.editor.snap_x = None;
                self.editor.snap_y = None;
                true
            }
            EditorSelection::Text(id) => {
                self.editor_edit_text(&id, |text| {
                    text.x = 0.5;
                    text.y = 0.72;
                });
                self.editor.snap_x = None;
                self.editor.snap_y = None;
                true
            }
            EditorSelection::Graphic(id) => {
                self.editor_edit_graphic(&id, |graphic| {
                    graphic.x = 0.5;
                    graphic.y = 0.5;
                });
                self.editor.snap_x = None;
                self.editor.snap_y = None;
                true
            }
            _ => false,
        }
    }

    pub fn editor_text_focused(&self) -> bool {
        self.editor.text_edit.focused
            || self.editor.caption_edit.focused
            || self.editor.media_search.focused
            || self.editor.sticker_search.focused
    }

    pub fn editor_open_context_menu(&mut self, segment: usize, x: f32, y: f32) {
        if x.is_finite() && y.is_finite() {
            self.set_editor_selection(EditorSelection::Segment(segment));
            self.editor.context_menu = Some(EditorContextMenu { x, y, segment });
        }
    }

    pub fn editor_close_context_menu(&mut self) {
        self.editor.context_menu = None;
    }

    /// Starts dragging a clip body: moves its whole timeline position without changing the
    /// source in/out points. Empty space can be created before it or consumed to reach 0:00.
    pub fn editor_begin_clip_move(&mut self, index: usize) {
        self.set_editor_selection(EditorSelection::Segment(index));
        if let Some(preview) = &self.preview
            && preview.playing()
        {
            preview.pause();
        }
        self.editor.timeline_view = self.editor_view_duration();
        self.editor.drag_view = self.editor.timeline_view;
        self.editor.snap_time = None;
        self.editor.snap_x = None;
        self.editor.snap_y = None;
        self.editor.drag_clip = Some(index);
        self.editor.drag_origin = self.edits.clone();
    }

    pub fn editor_drag_clip_move(&mut self, index: usize, delta_seconds: f64) {
        let Some(origin) = self.editor.drag_origin.clone() else { return };
        if !delta_seconds.is_finite() {
            return;
        }
        let mut next = origin.clone();
        let spans = origin.spans();
        if index >= spans.len() {
            return;
        }
        let span = spans[index];
        let length = span.length();
        let mut base_before = 0.0;
        for previous in &spans[..index] {
            base_before += previous.gap_before.max(0.0) + previous.length();
        }
        let old_gap = span.gap_before.max(0.0);
        let old_start = base_before + old_gap;
        let old_end = old_start + length;
        let next_start = spans.get(index + 1).map(|next| old_end + next.gap_before.max(0.0));
        let view = self.editor.timeline_view.max(length + 0.1);
        let min_start = base_before;
        // The last clip can always move right into free empty space, even when the timeline
        // auto-fitted to just the clip after a move to 0:00. The view grows during the drag
        // so there is always visible room in front of the clip.
        const MAX_GAP_SECONDS: f64 = 86_400.0;
        let max_start = next_start
            .map(|start| (start - length).max(min_start))
            .unwrap_or(min_start + MAX_GAP_SECONDS);
        let mut new_start = (old_start + delta_seconds).clamp(min_start, max_start);

        // Light snapping to 0:00, the playhead, the previous clip end, and the next clip edge.
        let threshold = (view * 0.008).clamp(0.02, 0.4);
        let playhead = self.playhead();
        let mut candidates: Vec<(f64, f64)> =
            vec![(0.0, 0.0), (playhead, playhead), (base_before, base_before)];
        if let Some(next_start) = next_start {
            candidates.push((next_start - length, next_start));
        }
        candidates.push((playhead - length, playhead));
        let mut snapped = None;
        for (start, snap_time) in candidates {
            if start < min_start - 1e-9 || start > max_start + 1e-9 {
                continue;
            }
            if (start - new_start).abs() <= threshold {
                new_start = start;
                snapped = Some(snap_time);
                break;
            }
        }
        self.editor.snap_time = snapped;

        let new_gap = (new_start - base_before).max(0.0);
        next.segments[index].gap_before = new_gap;
        if let Some(origin_next_gap) = spans.get(index + 1).map(|next| next.gap_before.max(0.0))
            && let Some(next_span) = next.segments.get_mut(index + 1)
        {
            let moved = new_start - old_start;
            next_span.gap_before = (origin_next_gap - moved).max(0.0);
        }
        next.sync_trim_bounds();
        clamp_texts_and_markers(&mut next);
        self.editor_apply_live(next);
    }

    pub fn editor_begin_segment_edge(&mut self, index: usize, is_start: bool) {
        self.set_editor_selection(EditorSelection::Segment(index));
        // Trimming is a scrub-style gesture: pause playback so the preview frame follows the
        // edge instead of running away under it.
        if let Some(preview) = &self.preview
            && preview.playing()
        {
            preview.pause();
        }
        // Freeze the timeline scale for the whole gesture so the handle tracks the pointer
        // and trimming creates visible empty space instead of rescaling every frame.
        self.editor.timeline_view = self.editor_view_duration();
        self.editor.drag_playhead = Some(self.playhead());
        self.editor.snap_x = None;
        self.editor.snap_y = None;
        self.editor.drag_segment = Some((index, is_start));
        self.editor.drag_origin = self.edits.clone();
    }

    /// Moves a video clip by a keyboard step, recording one undo entry.
    pub fn editor_key_move_clip(&mut self, index: usize, delta: f64) {
        self.editor_begin_clip_move(index);
        self.editor_drag_clip_move(index, delta);
        self.editor_commit_drag();
    }

    /// Trims one edge of a video clip by a keyboard step, recording one undo entry.
    pub fn editor_key_trim_segment(&mut self, index: usize, is_start: bool, delta: f64) {
        self.editor_begin_segment_edge(index, is_start);
        self.editor_drag_segment_edge(index, is_start, delta);
        self.editor_commit_drag();
    }

    pub fn editor_key_move_audio_clip(&mut self, id: &str, delta: f64) {
        self.editor_begin_audio_drag(id, AudioDragEdge::Move);
        self.editor_drag_audio(id, AudioDragEdge::Move, delta);
        self.editor_commit_drag();
    }

    pub fn editor_key_trim_audio_clip(&mut self, id: &str, edge: AudioDragEdge, delta: f64) {
        self.editor_begin_audio_drag(id, edge);
        self.editor_drag_audio(id, edge, delta);
        self.editor_commit_drag();
    }

    pub fn editor_drag_segment_edge(&mut self, index: usize, is_start: bool, delta_seconds: f64) {
        let Some(origin) = self.editor.drag_origin.clone() else { return };
        let mut next = origin.clone();
        if index >= next.segments.len() || !delta_seconds.is_finite() {
            return;
        }
        let original = next.segments[index];
        let origin_spans = origin.spans();
        let origin_gap = original.gap_before.max(0.0);
        let origin_length = origin_spans[index].length();
        let origin_next_gap = origin_spans.get(index + 1).map(|span| span.gap_before.max(0.0));
        let source_duration = self.editor_source_duration_of(original.source).max(original.end);

        // A trim edge cannot cross its neighbours or the timeline start: start extensions eat
        // the existing leading gap, end extensions eat the next clip's gap.
        let mut delta_seconds = delta_seconds;
        if is_start {
            delta_seconds = delta_seconds.max(-origin_gap);
        } else if let Some(next_gap) = origin_next_gap {
            delta_seconds = delta_seconds.min(next_gap);
        }

        if original.is_freeze() {
            // Keep the frozen frame fixed and only change how long it is held.
            let duration = original.end - original.start;
            let delta_duration = if is_start { -delta_seconds } else { delta_seconds };
            let new_duration = (duration + delta_duration).max(MIN_TRIM_SECONDS);
            if original.reverse {
                let upper = (original.end - MIN_TRIM_SECONDS).max(0.0);
                next.segments[index].start = (original.end - new_duration).clamp(0.0, upper);
            } else {
                let lower = (original.start + MIN_TRIM_SECONDS).min(source_duration);
                let upper = source_duration.max(lower);
                next.segments[index].end = (original.start + new_duration).clamp(lower, upper);
            }
            if next.segments[index].length() < MIN_TRIM_SECONDS {
                return;
            }
            let new_length = next.segments[index].length();
            apply_trim_layout(
                &mut next,
                index,
                is_start,
                origin_gap,
                origin_length,
                new_length,
                origin_next_gap,
            );
            next.sync_trim_bounds();
            clamp_texts_and_markers(&mut next);
            self.editor_apply_live(next);
            if let Some(edge) = self.editor_segment_edge_time(index, is_start) {
                self.editor_show_frame(edge);
            }
            return;
        }

        let scale = original.speed.max(0.01);
        let delta_source = delta_seconds * scale;
        // Match the media validator's minimum source span even at slow speeds.
        let minimum_source = (MIN_TRIM_SECONDS * scale).max(0.01);
        if original.reverse {
            if is_start {
                // The timeline start is the source end; trimming in moves the source end left.
                let lower = original.start + minimum_source;
                next.segments[index].end = (original.end - delta_source)
                    .clamp(lower.min(source_duration), source_duration);
            } else {
                // The timeline end is the source start; extending backwards lowers the source start.
                let upper = (original.end - minimum_source).max(0.0);
                next.segments[index].start = (original.start - delta_source).clamp(0.0, upper);
            }
        } else if is_start {
            let upper = (original.end - minimum_source).max(original.start);
            next.segments[index].start = (original.start + delta_source).clamp(0.0, upper);
        } else {
            let lower = original.start + minimum_source;
            next.segments[index].end =
                (original.end + delta_source).clamp(lower.min(source_duration), source_duration);
        }
        if next.segments[index].length() < MIN_TRIM_SECONDS {
            return;
        }
        let new_length = next.segments[index].length();
        apply_trim_layout(
            &mut next,
            index,
            is_start,
            origin_gap,
            origin_length,
            new_length,
            origin_next_gap,
        );
        next.sync_trim_bounds();
        clamp_texts_and_markers(&mut next);
        self.editor_apply_live(next);
        if let Some(edge) = self.editor_segment_edge_time(index, is_start) {
            self.editor_show_frame(edge);
        }
    }

    pub fn editor_add_source_prepared(&mut self, clip: PreparedClip) {
        if let Some(preview) = &self.preview {
            preview.add_source(clip.clone());
        }
        let pending = self.editor.pending_external.as_deref() == Some(clip.clip_id.as_str());
        if pending {
            self.editor.pending_external = None;
        }
        let id = clip.clip_id.clone();
        let duration = clip.duration_seconds;
        self.editor.extra_sources.insert(id.clone(), clip);
        if pending {
            self.notice = None;
            self.editor_append_external_span(&id, duration);
        }
        let missing = self.edits.as_ref().and_then(|edits| {
            if !edits.audio_detached {
                return None;
            }
            let index = edits.sources.iter().position(|source| source == &id)?;
            let source = u16::try_from(index + 1).ok()?;
            if edits.audio_clips.iter().any(|clip| clip.source == source) {
                return None;
            }
            Some((source, edits.spans()))
        });
        if let Some((source, spans)) = missing {
            let streams: Vec<u32> = self
                .editor
                .extra_sources
                .get(&id)
                .map(|clip| clip.tracks.iter().map(|track| track.stream_index).collect())
                .unwrap_or_default();
            let mut clips = Vec::new();
            let mut cursor = 0.0;
            for (span_index, span) in spans.iter().enumerate() {
                cursor += span.gap_before.max(0.0);
                let start = cursor;
                cursor += span.length();
                if span.source != source || span.is_freeze() {
                    continue;
                }
                let transition_in = laqtah_contract::transition_fade_in(&spans, span_index) as f32;
                let transition_out =
                    laqtah_contract::transition_fade_out(&spans, span_index) as f32;
                for stream_index in &streams {
                    let mut clip = AudioClip::new(
                        format!("audio-{stream_index}-{}", laqtah_storage::storage::new_clip_id()),
                        source,
                        *stream_index,
                        start,
                        span.start,
                        span.end,
                        span.speed,
                        span.reverse,
                    );
                    clip.volume = span.volume;
                    clip.fade_in = span.fade_in;
                    clip.fade_out = span.fade_out;
                    clip.transition_fade_in = transition_in;
                    clip.transition_fade_out = transition_out;
                    clips.push(clip);
                }
            }
            if !clips.is_empty() {
                self.change_edits(move |edits| edits.audio_clips.extend(clips));
            }
        }
    }

    // ── text overlays ──────────────────────────────────────────────────────

    /// Adds a text overlay at the playhead using the chosen text style card.
    pub fn editor_add_text_style(&mut self, style_index: usize) {
        let total = self.editor_duration();
        if total < 0.1 {
            return;
        }
        let style = TEXT_STYLES[style_index.min(TEXT_STYLES.len() - 1)];
        let playhead = self.playhead().clamp(0.0, total);
        let mut start = playhead.min((total - 0.25).max(0.0));
        let mut end = (start + 3.0).min(total);
        if end - start < 0.3 {
            end = total;
            start = (end - 0.5).max(0.0);
        }
        let id = format!("text-{}", laqtah_storage::storage::new_clip_id());
        let layer =
            self.edits.as_ref().map_or(0, |edits| next_free_overlay_layer(edits, start, end, None));
        let overlay = TextOverlay {
            id: id.clone(),
            text: style.sample.into(),
            start,
            end,
            layer,
            x: 0.5,
            y: style.y,
            size: style.size,
            color: style.color.into(),
            font: style.font,
            weight: style.weight,
            outline: style.outline,
            opacity: 1.0,
            keyframes: Vec::new(),
        };
        self.editor.last_text_style = style_index.min(TEXT_STYLES.len() - 1);
        self.change_edits(|edits| edits.texts.push(overlay));
        self.set_editor_selection(EditorSelection::Text(id));
        self.sync_editor_text_buffer();
    }

    /// Adds a text overlay using the quick preset chosen by the toolbar or shortcut.
    pub fn editor_add_text(&mut self, preset: TextPreset) {
        let index = match preset {
            TextPreset::Title => 0,
            TextPreset::Subtitle => 1,
            TextPreset::Caption => 2,
        };
        self.editor_add_text_style(index);
    }

    pub fn editor_add_text_default(&mut self) {
        self.editor_add_text_style(self.editor.last_text_style);
    }

    pub fn editor_select_text(&mut self, id: &str) {
        if self.edits.as_ref().is_some_and(|edits| edits.texts.iter().any(|text| text.id == id)) {
            self.set_editor_selection(EditorSelection::Text(id.to_string()));
            self.editor.inspector_tab = InspectorTab::General;
            self.sync_editor_text_buffer();
        }
    }

    /// Edits one text overlay's fields in the model.
    pub fn editor_edit_text_live(
        &mut self,
        id: &str,
        edit: impl FnOnce(&mut TextOverlay),
        done: bool,
    ) {
        let id = id.to_string();
        self.editor_live_change(done, move |edits| {
            let total = edits.duration();
            if let Some(text) = edits.texts.iter_mut().find(|text| text.id == id) {
                edit(text);
                text.start = text.start.clamp(0.0, (total - 0.05).max(0.0));
                text.end = text.end.clamp((text.start + 0.02).min(total), total);
                sanitize_text_keys(text);
            }
        });
    }

    pub fn editor_edit_text(&mut self, id: &str, edit: impl FnOnce(&mut TextOverlay)) {
        self.editor_edit_text_live(id, edit, true);
    }

    /// Applies the inspector text field buffer to the selected overlay as a live typing edit.
    pub fn editor_type_text_buffer(&mut self) {
        let EditorSelection::Text(id) = self.editor.selection.clone() else { return };
        let content = self.editor.text_edit.text.clone();
        self.editor_edit_text_live(&id, move |text| text.text = content, false);
    }

    /// Applies the inspector text field buffer to the selected overlay as one committed edit.
    pub fn editor_apply_text_buffer(&mut self) {
        let EditorSelection::Text(id) = self.editor.selection.clone() else { return };
        let content = self.editor.text_edit.text.clone();
        self.editor_edit_text(&id, move |text| text.text = content);
    }

    pub fn editor_delete_text(&mut self, id: &str) {
        let id = id.to_string();
        self.change_edits(|edits| {
            edits.texts.retain(|text| text.id != id);
            compact_overlay_layers(edits);
        });
        self.set_editor_selection(EditorSelection::None);
        self.sync_editor_text_buffer();
    }

    /// Adds (or replaces) a motion key at the playhead from the text's current pose.
    pub fn editor_add_text_keyframe(&mut self, id: &str) {
        let playhead = self.playhead();
        let id = id.to_string();
        self.change_edits(move |edits| {
            if let Some(text) = edits.texts.iter_mut().find(|text| text.id == id) {
                let length = (text.end - text.start).max(0.0);
                let relative = (playhead - text.start).clamp(0.0, length);
                let pose = text.pose_at(playhead);
                if let Some(existing) =
                    text.keyframes.iter_mut().find(|key| (key.at - relative).abs() < 0.08)
                {
                    existing.at = relative;
                    existing.x = pose.x;
                    existing.y = pose.y;
                    existing.scale = pose.scale;
                    existing.opacity = pose.opacity;
                } else {
                    text.keyframes.push(TextKeyframe {
                        at: relative,
                        x: pose.x,
                        y: pose.y,
                        scale: pose.scale,
                        opacity: pose.opacity,
                    });
                }
                sanitize_text_keys(text);
            }
        });
    }

    /// Removes all motion keys from a text overlay, returning it to its static pose.
    pub fn editor_clear_text_keyframes(&mut self, id: &str) {
        let id = id.to_string();
        self.change_edits(|edits| {
            if let Some(text) = edits.texts.iter_mut().find(|text| text.id == id) {
                text.keyframes.clear();
            }
        });
    }

    pub fn editor_begin_text_preview_drag(&mut self, id: &str) {
        self.set_editor_selection(EditorSelection::Text(id.to_string()));
        self.sync_editor_text_buffer();
        self.editor.snap_x = None;
        self.editor.snap_y = None;
        self.editor.drag_origin = self.edits.clone();
    }

    pub fn editor_begin_text_preview_resize(&mut self, id: &str) {
        self.set_editor_selection(EditorSelection::Text(id.to_string()));
        self.sync_editor_text_buffer();
        self.editor.snap_x = None;
        self.editor.snap_y = None;
        self.editor.drag_origin = self.edits.clone();
    }

    pub fn editor_drag_text_position(&mut self, id: &str, dx: f32, dy: f32) {
        let Some(origin) = self.editor.drag_origin.clone() else { return };
        let playhead = self.playhead();
        let mut next = origin.clone();
        let snap_x;
        let snap_y;
        let Some(text) = next.texts.iter_mut().find(|text| text.id == id) else { return };
        if text.keyframes.is_empty() {
            let (x, gx) = snap_axis(text.x + dx, 0.02, 0.98);
            let (y, gy) = snap_axis(text.y + dy, 0.04, 0.96);
            text.x = x;
            text.y = y;
            snap_x = gx;
            snap_y = gy;
        } else {
            let length = (text.end - text.start).max(0.0);
            let relative = (playhead - text.start).clamp(0.0, length);
            let pose = text.pose_at(playhead);
            let (x, gx) = snap_axis(pose.x + dx, 0.02, 0.98);
            let (y, gy) = snap_axis(pose.y + dy, 0.04, 0.96);
            snap_x = gx;
            snap_y = gy;
            if let Some(key) =
                text.keyframes.iter_mut().find(|key| (key.at - relative).abs() < 0.12)
            {
                key.x = x;
                key.y = y;
            } else {
                text.keyframes.push(TextKeyframe {
                    at: relative,
                    x,
                    y,
                    scale: pose.scale,
                    opacity: pose.opacity,
                });
                text.keyframes
                    .sort_by(|a, b| a.at.partial_cmp(&b.at).unwrap_or(std::cmp::Ordering::Equal));
            }
        }
        self.editor.snap_x = snap_x;
        self.editor.snap_y = snap_y;
        self.editor_apply_live(next);
    }

    /// Resizes a text overlay by dragging a preview handle. `dx`/`dy` and `box_w`/`box_h`
    /// are normalised to the preview picture width/height.
    #[allow(clippy::too_many_arguments)]
    pub fn editor_drag_text_resize(
        &mut self,
        id: &str,
        handle_x: f32,
        handle_y: f32,
        dx: f32,
        dy: f32,
        box_w: f32,
        box_h: f32,
    ) {
        let Some(origin) = self.editor.drag_origin.clone() else { return };
        let playhead = self.playhead();
        let Some(base) = origin.texts.iter().find(|text| text.id == id).cloned() else { return };
        let box_w = box_w.max(0.02);
        let box_h = box_h.max(0.02);
        let x_axis = handle_x != 0.0;
        let y_axis = handle_y != 0.0;
        let factor = if x_axis && y_axis {
            1.0 + 0.5 * (handle_x * dx / box_w + handle_y * dy / box_h)
        } else if x_axis {
            1.0 + handle_x * dx / box_w
        } else if y_axis {
            1.0 + handle_y * dy / box_h
        } else {
            1.0
        };
        let factor = factor.clamp(0.2, 5.0);
        let mut next = origin;
        let Some(text) = next.texts.iter_mut().find(|text| text.id == id) else { return };
        if text.keyframes.is_empty() {
            let size0 = text.size.max(1e-4);
            let new_size = (size0 * factor).clamp(0.005, 0.5);
            let actual = new_size / size0;
            let shift_x = handle_x * box_w * 0.5 * (actual - 1.0);
            let shift_y = handle_y * box_h * 0.5 * (actual - 1.0);
            text.size = new_size;
            text.x = (base.x + shift_x).clamp(0.02, 0.98);
            text.y = (base.y + shift_y).clamp(0.04, 0.96);
        } else {
            let length = (base.end - base.start).max(0.0);
            let relative = (playhead - base.start).clamp(0.0, length);
            let pose = base.pose_at(playhead);
            let new_scale = (pose.scale * factor).clamp(0.1, 4.0);
            let actual = new_scale / pose.scale.max(0.05);
            let shift_x = handle_x * box_w * 0.5 * (actual - 1.0);
            let shift_y = handle_y * box_h * 0.5 * (actual - 1.0);
            let x = (pose.x + shift_x).clamp(0.02, 0.98);
            let y = (pose.y + shift_y).clamp(0.04, 0.96);
            if let Some(key) =
                text.keyframes.iter_mut().find(|key| (key.at - relative).abs() < 0.12)
            {
                key.x = x;
                key.y = y;
                key.scale = new_scale;
            } else {
                text.keyframes.push(TextKeyframe {
                    at: relative,
                    x,
                    y,
                    scale: new_scale,
                    opacity: pose.opacity,
                });
                text.keyframes
                    .sort_by(|a, b| a.at.partial_cmp(&b.at).unwrap_or(std::cmp::Ordering::Equal));
            }
            sanitize_text_keys(text);
        }
        self.editor.snap_x = None;
        self.editor.snap_y = None;
        self.editor_apply_live(next);
    }

    pub fn editor_key_text_move(&mut self, id: &str, delta: f64) {
        self.editor_begin_text_timeline(id);
        self.editor_drag_text_timeline(id, delta, 0.0);
        self.editor_commit_drag();
    }

    pub fn editor_key_text_trim(&mut self, id: &str, is_start: bool, delta: f64) {
        self.editor_begin_text_timeline(id);
        self.editor_drag_text_edge(id, is_start, delta);
        self.editor_commit_drag();
    }

    pub fn editor_key_graphic_move(&mut self, id: &str, delta: f64) {
        self.editor_begin_graphic_timeline(id);
        self.editor_drag_graphic_timeline(id, delta, 0.0);
        self.editor_commit_drag();
    }

    pub fn editor_key_graphic_trim(&mut self, id: &str, is_start: bool, delta: f64) {
        self.editor_begin_graphic_timeline(id);
        self.editor_drag_graphic_edge(id, is_start, delta);
        self.editor_commit_drag();
    }

    pub fn editor_key_caption_move(&mut self, id: &str, delta: f64) {
        self.editor_begin_caption_timeline(id);
        self.editor_drag_caption_timeline(id, delta, 0.0);
        self.editor_commit_drag();
    }

    pub fn editor_key_caption_trim(&mut self, id: &str, is_start: bool, delta: f64) {
        self.editor_begin_caption_timeline(id);
        self.editor_drag_caption_edge(id, is_start, delta);
        self.editor_commit_drag();
    }

    pub fn editor_begin_text_timeline(&mut self, id: &str) {
        self.set_editor_selection(EditorSelection::Text(id.to_string()));
        self.sync_editor_text_buffer();
        self.editor.overlay_drag_invalid = false;
        self.editor.drag_origin = self.edits.clone();
    }

    pub fn editor_drag_text_timeline(&mut self, id: &str, delta_seconds: f64, delta_y: f32) {
        let Some(origin) = self.editor.drag_origin.clone() else { return };
        let Some(base) = origin.texts.iter().find(|text| text.id == id).cloned() else {
            return;
        };
        let total = origin.duration();
        let length = base.end - base.start;
        let start = (base.start + delta_seconds).clamp(0.0, (total - length).max(0.0));
        let layer = overlay_move_layer(&origin, base.layer, delta_y);
        if overlay_layer_busy(&origin, layer, start, start + length, Some(id)) {
            self.editor.overlay_drag_invalid = true;
            return;
        }
        self.editor.overlay_drag_invalid = false;
        let mut next = origin;
        if let Some(text) = next.texts.iter_mut().find(|text| text.id == id) {
            text.start = start;
            text.end = start + length;
            text.layer = layer;
        }
        self.editor_apply_live(next);
    }

    pub fn editor_drag_text_edge(&mut self, id: &str, is_start: bool, delta_seconds: f64) {
        let Some(origin) = self.editor.drag_origin.clone() else { return };
        let total = self.editor_duration();
        let Some(base) = origin.texts.iter().find(|text| text.id == id).cloned() else {
            return;
        };
        let (previous_end, next_start) =
            overlay_layer_limits(&origin, base.layer, &base.id, base.start, base.end);
        let mut next = origin;
        let Some(text) = next.texts.iter_mut().find(|text| text.id == id) else { return };
        const MIN_TEXT: f64 = 0.1;
        let old_start = text.start;
        if is_start {
            let lower = previous_end.max(0.0);
            let upper = (text.end - MIN_TEXT).max(lower);
            text.start = (text.start + delta_seconds).clamp(lower, upper);
            let shift = text.start - old_start;
            for key in &mut text.keyframes {
                key.at -= shift;
            }
        } else {
            let lower = text.start + MIN_TEXT;
            let upper = next_start.min(total).max(lower);
            text.end = (text.end + delta_seconds).clamp(lower, upper);
        }
        sanitize_text_keys(text);
        self.editor_apply_live(next);
    }

    // ── graphics ──────────────────────────────────────────────────────────

    fn editor_start_window(&self) -> Option<(f64, f64)> {
        let total = self.editor_duration();
        if total < 0.1 {
            return None;
        }
        let playhead = self.playhead().clamp(0.0, total);
        let mut start = playhead.min((total - 0.25).max(0.0));
        let mut end = (start + 3.0).min(total);
        if end - start < 0.3 {
            end = total;
            start = (end - 0.5).max(0.0);
        }
        Some((start, end))
    }

    fn editor_push_graphic(&mut self, mut graphic: GraphicOverlay) {
        let total = self.editor_duration();
        let Some((start, end)) = self.editor_start_window() else { return };
        graphic.start = start;
        graphic.end = end;
        graphic.layer =
            self.edits.as_ref().map_or(0, |edits| next_free_overlay_layer(edits, start, end, None));
        sanitize_graphic(&mut graphic, total);
        let id = graphic.id.clone();
        self.change_edits(|edits| edits.graphics.push(graphic));
        self.set_editor_selection(EditorSelection::Graphic(id));
        self.editor.tab = EditorTab::Graphics;
        self.sync_editor_text_buffer();
        self.editor_refresh_graphic_pixels();
    }

    pub fn editor_add_shape(&mut self, shape: ShapeKind) {
        let id = format!("shape-{}", laqtah_storage::storage::new_clip_id());
        self.editor_push_graphic(GraphicOverlay {
            id,
            kind: GraphicKind::Shape,
            start: 0.0,
            end: 0.0,
            layer: 0,
            x: 0.5,
            y: 0.5,
            width: 0.32,
            height: 0.22,
            opacity: 0.85,
            color: "#ff7a45".into(),
            shape,
            path: String::new(),
            sticker: "★".into(),
            blur: 20.0,
            radius: 0.12,
        });
    }

    pub fn editor_add_sticker(&mut self, symbol: &str) {
        let symbol = symbol.trim();
        if symbol.is_empty() {
            return;
        }
        let id = format!("sticker-{}", laqtah_storage::storage::new_clip_id());
        self.editor_push_graphic(GraphicOverlay {
            id,
            kind: GraphicKind::Sticker,
            start: 0.0,
            end: 0.0,
            layer: 0,
            x: 0.5,
            y: 0.45,
            width: 0.26,
            height: 0.26,
            opacity: 1.0,
            color: "#ffd166".into(),
            shape: ShapeKind::Rectangle,
            path: String::new(),
            sticker: symbol.to_string(),
            blur: 20.0,
            radius: 0.12,
        });
    }

    pub fn editor_add_blur_box(&mut self) {
        let id = format!("blur-{}", laqtah_storage::storage::new_clip_id());
        self.editor_push_graphic(GraphicOverlay {
            id,
            kind: GraphicKind::BlurBox,
            start: 0.0,
            end: 0.0,
            layer: 0,
            x: 0.5,
            y: 0.5,
            width: 0.38,
            height: 0.26,
            opacity: 1.0,
            color: "#ffffff".into(),
            shape: ShapeKind::Rectangle,
            path: String::new(),
            sticker: "★".into(),
            blur: 20.0,
            radius: 0.12,
        });
    }

    pub fn editor_add_image_overlay(&mut self, path: String) {
        if path.trim().is_empty() {
            self.notice = Some(Notice::error("Choose an image file first."));
            return;
        }
        let id = format!("image-{}", laqtah_storage::storage::new_clip_id());
        self.editor_push_graphic(GraphicOverlay {
            id,
            kind: GraphicKind::Image,
            start: 0.0,
            end: 0.0,
            layer: 0,
            x: 0.5,
            y: 0.5,
            width: 0.36,
            height: 0.36,
            opacity: 1.0,
            color: "#ffffff".into(),
            shape: ShapeKind::Rectangle,
            path,
            sticker: "★".into(),
            blur: 20.0,
            radius: 0.12,
        });
    }

    pub fn editor_choose_image(&mut self, tx: &mut rune::Tx) {
        tx.open_file(
            rune::FileDialogOptions {
                title: "Choose an image overlay".into(),
                ..Default::default()
            }
            .filter("Images", &["png", "jpg", "jpeg", "webp", "gif"]),
            |state: &mut State, result, _| match result {
                Ok(Some(path)) => match path.into_os_string().into_string() {
                    Ok(path) => state.editor_add_image_overlay(path),
                    Err(_) => {
                        state.notice = Some(Notice::error("The image path must be valid Unicode."));
                    }
                },
                Ok(None) => {}
                Err(error) => {
                    state.notice =
                        Some(Notice::error(format!("Could not open the image picker: {error}")));
                }
            },
        );
    }

    /// Replaces the image file of an existing image overlay, keeping its timing and placement.
    pub fn editor_replace_graphic_image(&mut self, id: &str, tx: &mut rune::Tx) {
        let id = id.to_string();
        tx.open_file(
            rune::FileDialogOptions { title: "Replace image overlay".into(), ..Default::default() }
                .filter("Images", &["png", "jpg", "jpeg", "webp", "gif"]),
            move |state: &mut State, result, _| match result {
                Ok(Some(path)) => match path.into_os_string().into_string() {
                    Ok(path) if !path.trim().is_empty() => {
                        let id = id.clone();
                        state.editor_edit_graphic(&id, move |graphic| graphic.path = path);
                    }
                    Ok(_) => {
                        state.notice = Some(Notice::error("The image path must be valid Unicode."));
                    }
                    Err(_) => {
                        state.notice = Some(Notice::error("The image path must be valid Unicode."));
                    }
                },
                Ok(None) => {}
                Err(error) => {
                    state.notice =
                        Some(Notice::error(format!("Could not open the image picker: {error}")));
                }
            },
        );
    }

    pub fn editor_edit_graphic_live(
        &mut self,
        id: &str,
        edit: impl FnOnce(&mut GraphicOverlay),
        done: bool,
    ) {
        let id = id.to_string();
        let total = self.editor_duration();
        self.editor_live_change(done, move |edits| {
            if let Some(graphic) = edits.graphics.iter_mut().find(|item| item.id == id) {
                edit(graphic);
                sanitize_graphic(graphic, total);
            }
        });
    }

    pub fn editor_edit_graphic(&mut self, id: &str, edit: impl FnOnce(&mut GraphicOverlay)) {
        self.editor_edit_graphic_live(id, edit, true);
    }

    pub fn editor_delete_graphic(&mut self, id: &str) {
        let id = id.to_string();
        self.change_edits(|edits| {
            edits.graphics.retain(|item| item.id != id);
            compact_overlay_layers(edits);
        });
        self.set_editor_selection(EditorSelection::None);
        self.sync_editor_text_buffer();
        self.editor_refresh_graphic_pixels();
    }

    pub fn editor_begin_graphic_preview_drag(&mut self, id: &str) {
        self.set_editor_selection(EditorSelection::Graphic(id.to_string()));
        self.sync_editor_text_buffer();
        self.editor.snap_x = None;
        self.editor.snap_y = None;
        self.editor.drag_origin = self.edits.clone();
    }

    pub fn editor_begin_graphic_preview_resize(&mut self, id: &str) {
        self.set_editor_selection(EditorSelection::Graphic(id.to_string()));
        self.sync_editor_text_buffer();
        self.editor.snap_x = None;
        self.editor.snap_y = None;
        self.editor.drag_origin = self.edits.clone();
    }

    pub fn editor_drag_graphic_position(&mut self, id: &str, dx: f32, dy: f32) {
        let Some(origin) = self.editor.drag_origin.clone() else { return };
        let mut next = origin;
        let Some(graphic) = next.graphics.iter_mut().find(|item| item.id == id) else { return };
        let (x, gx) = snap_axis(graphic.x + dx, 0.0, 1.0);
        let (y, gy) = snap_axis(graphic.y + dy, 0.0, 1.0);
        graphic.x = x;
        graphic.y = y;
        self.editor.snap_x = gx;
        self.editor.snap_y = gy;
        self.editor_apply_live(next);
    }

    /// Resizes a graphic overlay by dragging a preview handle. `dx`/`dy` are normalised to
    /// the preview picture width/height; `keep_aspect` preserves the overlay's ratio.
    #[allow(clippy::too_many_arguments)]
    pub fn editor_drag_graphic_resize(
        &mut self,
        id: &str,
        handle_x: f32,
        handle_y: f32,
        dx: f32,
        dy: f32,
        keep_aspect: bool,
    ) {
        let Some(origin) = self.editor.drag_origin.clone() else { return };
        let Some(base) = origin.graphics.iter().find(|item| item.id == id).cloned() else {
            return;
        };
        let sx = handle_x;
        let sy = handle_y;
        let mut width = base.width;
        let mut height = base.height;
        let ratio = if base.height > 1e-4 { base.width / base.height } else { 1.0 };
        if keep_aspect {
            let factor_x =
                if sx != 0.0 { (base.width + sx * dx) / base.width.max(1e-4) } else { 1.0 };
            let factor_y =
                if sy != 0.0 { (base.height + sy * dy) / base.height.max(1e-4) } else { 1.0 };
            let factor = if sx != 0.0 && sy != 0.0 {
                0.5 * (factor_x + factor_y)
            } else if sx != 0.0 {
                factor_x
            } else {
                factor_y
            };
            let factor = factor.clamp(0.001, 100.0);
            width = (base.width * factor).clamp(0.01, 1.0);
            height = (base.height * factor).clamp(0.01, 1.0);
            // Clamp the pair so both stay inside the frame while keeping the ratio.
            if width / height > ratio * 1.01 {
                width = (height * ratio).max(0.01);
            } else if height / width > (1.0 / ratio) * 1.01 {
                height = (width / ratio).max(0.01);
            }
        } else {
            if sx != 0.0 {
                width = (base.width + sx * dx).clamp(0.01, 1.0);
            }
            if sy != 0.0 {
                height = (base.height + sy * dy).clamp(0.01, 1.0);
            }
        }
        let mut x = base.x + sx * (width - base.width) / 2.0;
        let mut y = base.y + sy * (height - base.height) / 2.0;
        let mut snap_x = None;
        let mut snap_y = None;
        if !keep_aspect && sx != 0.0 {
            let fixed = base.x - sx * base.width / 2.0;
            let (snapped, guide) = snap_edge_to_guide(fixed, sx, width, 0.01, 1.0);
            width = snapped;
            x = (fixed + sx * width / 2.0).clamp(0.0, 1.0);
            snap_x = guide;
        }
        if !keep_aspect && sy != 0.0 {
            let fixed = base.y - sy * base.height / 2.0;
            let (snapped, guide) = snap_edge_to_guide(fixed, sy, height, 0.01, 1.0);
            height = snapped;
            y = (fixed + sy * height / 2.0).clamp(0.0, 1.0);
            snap_y = guide;
        }
        let mut next = origin;
        let Some(graphic) = next.graphics.iter_mut().find(|item| item.id == id) else { return };
        graphic.width = width;
        graphic.height = height;
        graphic.x = x;
        graphic.y = y;
        self.editor.snap_x = snap_x;
        self.editor.snap_y = snap_y;
        self.editor_apply_live(next);
    }

    pub fn editor_begin_graphic_timeline(&mut self, id: &str) {
        self.set_editor_selection(EditorSelection::Graphic(id.to_string()));
        self.sync_editor_text_buffer();
        self.editor.overlay_drag_invalid = false;
        self.editor.drag_origin = self.edits.clone();
    }

    pub fn editor_drag_graphic_timeline(&mut self, id: &str, delta_seconds: f64, delta_y: f32) {
        let Some(origin) = self.editor.drag_origin.clone() else { return };
        let Some(base) = origin.graphics.iter().find(|item| item.id == id).cloned() else {
            return;
        };
        let total = origin.duration();
        let length = base.end - base.start;
        let start = (base.start + delta_seconds).clamp(0.0, (total - length).max(0.0));
        let layer = overlay_move_layer(&origin, base.layer, delta_y);
        if overlay_layer_busy(&origin, layer, start, start + length, Some(id)) {
            self.editor.overlay_drag_invalid = true;
            return;
        }
        self.editor.overlay_drag_invalid = false;
        let mut next = origin;
        if let Some(graphic) = next.graphics.iter_mut().find(|item| item.id == id) {
            graphic.start = start;
            graphic.end = start + length;
            graphic.layer = layer;
        }
        self.editor_apply_live(next);
    }

    pub fn editor_drag_graphic_edge(&mut self, id: &str, is_start: bool, delta_seconds: f64) {
        let Some(origin) = self.editor.drag_origin.clone() else { return };
        let total = self.editor_duration();
        let Some(base) = origin.graphics.iter().find(|item| item.id == id).cloned() else {
            return;
        };
        let (previous_end, next_start) =
            overlay_layer_limits(&origin, base.layer, &base.id, base.start, base.end);
        let mut next = origin;
        let Some(graphic) = next.graphics.iter_mut().find(|item| item.id == id) else { return };
        const MIN_OVERLAY: f64 = 0.1;
        if is_start {
            let lower = previous_end.max(0.0);
            let upper = (graphic.end - MIN_OVERLAY).max(lower);
            graphic.start = (graphic.start + delta_seconds).clamp(lower, upper);
        } else {
            let lower = graphic.start + MIN_OVERLAY;
            let upper = next_start.min(total).max(lower);
            graphic.end = (graphic.end + delta_seconds).clamp(lower, upper);
        }
        self.editor_apply_live(next);
    }

    // ── captions ──────────────────────────────────────────────────────────

    pub fn editor_add_caption(&mut self) {
        let Some((start, end)) = self.editor_start_window() else { return };
        let id = format!("caption-{}", laqtah_storage::storage::new_clip_id());
        let layer =
            self.edits.as_ref().map_or(0, |edits| next_free_overlay_layer(edits, start, end, None));
        let cue = CaptionCue { id: id.clone(), start, end, text: "Caption".into(), layer };
        self.change_edits(|edits| edits.captions.push(cue));
        self.set_editor_selection(EditorSelection::Caption(id));
        self.editor.tab = EditorTab::Captions;
        self.sync_editor_text_buffer();
    }

    pub fn editor_edit_caption_live(
        &mut self,
        id: &str,
        edit: impl FnOnce(&mut CaptionCue),
        done: bool,
    ) {
        let id = id.to_string();
        self.editor_live_change(done, move |edits| {
            let total = edits.duration();
            let Some(index) = edits.captions.iter().position(|cue| cue.id == id) else {
                return;
            };
            let before = edits.captions[index].clone();
            let (previous_end, next_start) =
                overlay_layer_limits(edits, before.layer, &before.id, before.start, before.end);
            let cue = &mut edits.captions[index];
            edit(cue);
            let lower_start = previous_end;
            let upper_end = next_start.min(total).max(lower_start + 0.02);
            let start = cue.start.clamp(lower_start, (upper_end - 0.02).max(lower_start));
            let end = cue.end.clamp(start + 0.02, upper_end.max(start + 0.02));
            cue.start = start.min(end - 0.02);
            cue.end = end;
        });
    }

    pub fn editor_edit_caption(&mut self, id: &str, edit: impl FnOnce(&mut CaptionCue)) {
        self.editor_edit_caption_live(id, edit, true);
    }

    /// Applies the caption text buffer as a live typing edit.
    pub fn editor_type_caption_buffer(&mut self) {
        let EditorSelection::Caption(id) = self.editor.selection.clone() else { return };
        let content = self.editor.caption_edit.text.clone();
        self.editor_edit_caption_live(&id, move |cue| cue.text = content, false);
    }

    pub fn editor_apply_caption_buffer(&mut self) {
        let EditorSelection::Caption(id) = self.editor.selection.clone() else { return };
        let content = self.editor.caption_edit.text.clone();
        self.editor_edit_caption(&id, move |cue| cue.text = content);
    }

    pub fn editor_delete_caption(&mut self, id: &str) {
        let id = id.to_string();
        self.change_edits(|edits| {
            edits.captions.retain(|cue| cue.id != id);
            compact_overlay_layers(edits);
        });
        self.set_editor_selection(EditorSelection::None);
        self.sync_editor_text_buffer();
    }

    pub fn editor_begin_caption_timeline(&mut self, id: &str) {
        self.set_editor_selection(EditorSelection::Caption(id.to_string()));
        self.sync_editor_text_buffer();
        self.editor.overlay_drag_invalid = false;
        self.editor.drag_origin = self.edits.clone();
    }

    pub fn editor_drag_caption_timeline(&mut self, id: &str, delta_seconds: f64, delta_y: f32) {
        let Some(origin) = self.editor.drag_origin.clone() else { return };
        let Some(base) = origin.captions.iter().find(|cue| cue.id == id).cloned() else {
            return;
        };
        let total = origin.duration();
        let length = base.end - base.start;
        let start = (base.start + delta_seconds).clamp(0.0, (total - length).max(0.0));
        let layer = overlay_move_layer(&origin, base.layer, delta_y);
        if overlay_layer_busy(&origin, layer, start, start + length, Some(id)) {
            self.editor.overlay_drag_invalid = true;
            return;
        }
        self.editor.overlay_drag_invalid = false;
        let mut next = origin;
        if let Some(cue) = next.captions.iter_mut().find(|cue| cue.id == id) {
            cue.start = start;
            cue.end = start + length;
            cue.layer = layer;
        }
        self.editor_apply_live(next);
    }

    pub fn editor_drag_caption_edge(&mut self, id: &str, is_start: bool, delta_seconds: f64) {
        let Some(origin) = self.editor.drag_origin.clone() else { return };
        let total = self.editor_duration();
        let Some(base) = origin.captions.iter().find(|cue| cue.id == id).cloned() else {
            return;
        };
        let (previous_end, next_start) =
            overlay_layer_limits(&origin, base.layer, &base.id, base.start, base.end);
        let mut next = origin;
        let Some(cue) = next.captions.iter_mut().find(|cue| cue.id == id) else { return };
        const MIN_CAPTION: f64 = 0.1;
        if is_start {
            let lower = previous_end.max(0.0);
            let upper = (cue.end - MIN_CAPTION).max(lower);
            cue.start = (cue.start + delta_seconds).clamp(lower, upper);
        } else {
            let lower = cue.start + MIN_CAPTION;
            let upper = next_start.min(total).max(lower);
            cue.end = (cue.end + delta_seconds).clamp(lower, upper);
        }
        self.editor_apply_live(next);
    }

    /// Replaces the timeline's captions from a SubRip file, clamped to the edited duration.
    pub fn editor_import_srt(&mut self, path: &Path) {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) => {
                self.notice = Some(Notice::error(format!("Could not read captions: {error}")));
                return;
            }
        };
        let total = self.editor_duration();
        let mut cues = match laqtah_media::captions::parse_srt(&text) {
            Ok(cues) => cues,
            Err(error) => {
                self.notice = Some(Notice::error(format!("Could not import captions: {error:#}")));
                return;
            }
        };
        cues.retain_mut(|cue| {
            cue.start = cue.start.clamp(0.0, (total - 0.05).max(0.0));
            cue.end = cue.end.clamp((cue.start + 0.02).min(total), total);
            cue.end - cue.start >= 0.04
        });
        if cues.is_empty() {
            self.notice = Some(Notice::error("No caption cues fit inside the edited timeline."));
            return;
        }
        if let Some(edits) = self.edits.as_ref() {
            let mut layout = edits.clone();
            layout.captions.clear();
            for cue in &mut cues {
                cue.layer = next_free_overlay_layer(&layout, cue.start, cue.end, None);
                layout.captions.push(cue.clone());
            }
        }
        let count = cues.len();
        self.change_edits(|edits| edits.captions = cues);
        self.editor.tab = EditorTab::Captions;
        self.set_editor_selection(EditorSelection::None);
        self.sync_editor_text_buffer();
        self.notice = Some(Notice::info(format!(
            "Imported {count} caption cue{}.",
            if count == 1 { "" } else { "s" }
        )));
    }

    pub fn editor_export_srt(&mut self, path: &Path) {
        let Some(edits) = &self.edits else { return };
        if edits.captions.is_empty() {
            self.notice = Some(Notice::error("Add or import a caption before exporting SRT."));
            return;
        }
        let mut path = path.to_path_buf();
        if path.extension().is_none() {
            path.set_extension("srt");
        }
        let text = laqtah_media::captions::format_srt(&edits.captions);
        match std::fs::write(&path, text) {
            Ok(()) => {
                self.notice = Some(Notice::info(format!("Saved captions to {}", path.display())));
            }
            Err(error) => {
                self.notice = Some(Notice::error(format!("Could not save captions: {error}")));
            }
        }
    }

    pub fn editor_choose_import_srt(&mut self, tx: &mut rune::Tx) {
        tx.open_file(
            rune::FileDialogOptions { title: "Import captions (SRT)".into(), ..Default::default() }
                .filter("SubRip subtitles", &["srt"]),
            |state: &mut State, result, _| match result {
                Ok(Some(path)) => state.editor_import_srt(&path),
                Ok(None) => {}
                Err(error) => {
                    state.notice = Some(Notice::error(format!(
                        "Could not open the caption file picker: {error}"
                    )));
                }
            },
        );
    }

    pub fn editor_choose_export_srt(&mut self, tx: &mut rune::Tx) {
        if self.edits.as_ref().is_none_or(|edits| edits.captions.is_empty()) {
            self.notice = Some(Notice::error("Add or import a caption before exporting SRT."));
            return;
        }
        let name = self
            .selected()
            .map(|clip| format!("{}.srt", clip_title(clip)))
            .unwrap_or_else(|| "captions.srt".into());
        tx.save_file(
            rune::FileDialogOptions {
                title: "Export captions (SRT)".into(),
                file_name: Some(name),
                ..Default::default()
            }
            .filter("SubRip subtitles", &["srt"]),
            |state: &mut State, result, _| match result {
                Ok(Some(path)) => state.editor_export_srt(&path),
                Ok(None) => {}
                Err(error) => {
                    state.notice = Some(Notice::error(format!(
                        "Could not open the caption save dialog: {error}"
                    )));
                }
            },
        );
    }

    /// Keeps the decoded image overlays in step with the edit model. New or replaced image
    /// files decode on a background thread so a large PNG never blocks the interface frame.
    pub fn editor_refresh_graphic_pixels(&mut self) {
        let wanted: HashMap<String, String> = self
            .edits
            .as_ref()
            .map(|edits| {
                edits
                    .graphics
                    .iter()
                    .filter(|graphic| {
                        graphic.kind == GraphicKind::Image && !graphic.path.trim().is_empty()
                    })
                    .map(|graphic| (graphic.id.clone(), graphic.path.clone()))
                    .collect()
            })
            .unwrap_or_default();
        self.graphic_pixels.retain(|id, _| wanted.contains_key(id));
        self.graphic_source_paths
            .retain(|id, path| wanted.get(id).is_some_and(|wanted| wanted == path));
        for (id, path) in wanted {
            if self.graphic_pixels.contains_key(&id)
                || self.graphic_source_paths.get(&id).is_some_and(|current| current == &path)
            {
                continue;
            }
            let source = Path::new(&path);
            if !source.is_file() {
                continue;
            }
            self.graphic_source_paths.insert(id.clone(), path.clone());
            let sender = self.graphic_pixels_tx.clone();
            let waker = self.viewer_waker.clone();
            let thread_id = id.clone();
            let thread_path = source.to_path_buf();
            let spawned =
                std::thread::Builder::new().name("overlay-image".into()).spawn(move || {
                    if let Ok(picture) = laqtah_media::playback::decode_still(
                        &laqtah_media::tools::ffmpeg(),
                        &thread_path,
                    ) {
                        let pixels = rune::Pixels::new();
                        pixels.set(picture.width, picture.height, picture.rgba);
                        if sender.send((thread_id, path, pixels)).is_ok()
                            && let Some(waker) = waker
                        {
                            waker.as_ref()();
                        }
                    }
                });
            if spawned.is_err() {
                self.graphic_source_paths.remove(&id);
            }
        }
    }

    /// Drains image overlays decoded by background workers. Returns whether any landed.
    pub(crate) fn poll_graphic_pixels(&mut self) -> bool {
        let mut changed = false;
        while let Ok((id, path, pixels)) = self.graphic_pixels_rx.try_recv() {
            if self.graphic_source_paths.get(&id) == Some(&path) {
                self.graphic_pixels.insert(id, pixels);
                changed = true;
            }
        }
        changed
    }

    // ── export ─────────────────────────────────────────────────────────────

    pub fn editor_open_export(&mut self) {
        if self.can_export() && !self.exporting {
            self.editor.export_open = true;
            self.export_error = None;
        }
    }

    pub fn editor_close_export(&mut self) {
        if !self.exporting {
            self.editor.export_open = false;
        }
    }

    pub fn editor_cancel_export(&mut self) {
        if self.exporting
            && let Some(actions) = &self.actions
        {
            let _ = actions.send(Action::CancelExport);
        }
    }

    pub fn editor_export_options(&self) -> ExportOptions {
        let destination = if self.editor.export_format == ExportFormat::Mp4 {
            self.editor.export_destination
        } else {
            ExportDestination::ExportsFolder
        };
        ExportOptions {
            preset: self.editor.export_preset,
            format: self.editor.export_format,
            resolution: self.editor.export_resolution,
            fps: self.editor.export_fps,
            quality: self.editor.export_quality,
            destination,
            max_size_mb: self.editor.export_max_mb,
        }
    }

    /// Starts exporting the open edit through the controller job.
    pub fn editor_start_export(&mut self, tx: &mut rune::Tx) {
        if self.exporting {
            return;
        }
        let Some(edits) = self.edits.clone() else { return };
        let options = self.editor_export_options();
        let sent = self
            .actions
            .as_ref()
            .is_some_and(|actions| actions.send(Action::ExportProject { edits, options }).is_ok());
        if sent {
            self.exporting = true;
            self.export_progress = Some(0.0);
            self.export_error = None;
            self.notice = None;
        } else {
            self.show_toast(tx, "Could not start the export.", true);
        }
    }

    pub fn editor_delete_selection(&mut self) {
        match self.editor.selection.clone() {
            EditorSelection::Text(id) => self.editor_delete_text(&id),
            EditorSelection::Graphic(id) => self.editor_delete_graphic(&id),
            EditorSelection::Caption(id) => self.editor_delete_caption(&id),
            EditorSelection::AudioClip(id) => self.editor_delete_audio_clip(&id),
            EditorSelection::Gap(index) => self.editor_close_gap(index),
            EditorSelection::Segment(_) => self.editor_delete_segment(),
            EditorSelection::None => {}
        }
    }
}
