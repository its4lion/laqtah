//! Rune's [`TimelineState`] backs the viewer's filmstrip timeline.
//!
//! Rune owns the frame math, playhead, the trimmed clip model and transactional trim drags.
//! Laqtah keeps the media surface itself: the decoded filmstrip cells, trim caps and rails,
//! and the viewer's click-and-drag seek gesture.

use std::cell::RefCell;

use laqtah_media::edits::MIN_TRIM_SECONDS;
use rune_kit::{
    ClipId, Frame, RulerTick, SnapConfig, TimelineClip, TimelineDragKind, TimelineDragTransaction,
    TimelineRejectReason, TimelineState, TimelineTrack, TrackId,
};

/// One timeline frame is one millisecond, matching the trim step and the player clock.
pub const VIEWER_TIMELINE_FPS: f64 = 1000.0;

/// Lane height used when the viewer syncs its `TimelineState` viewport.
pub const VIEWER_TIMELINE_LANE_HEIGHT: f32 = 52.0;

const TRACK_ID: &str = "source";
const CLIP_ID: &str = "source";
const DEFAULT_LANE_WIDTH: f32 = 640.0;
const MIN_PX_PER_FRAME: f64 = 1e-6;
const MAX_PX_PER_FRAME: f64 = 1e6;

fn clip_id() -> ClipId {
    ClipId::new(CLIP_ID)
}

fn track_id() -> TrackId {
    TrackId::new(TRACK_ID)
}

/// Milliseconds (whole timeline frames) for a clip duration or position in seconds.
pub fn seconds_to_frame(seconds: f64) -> Frame {
    if !seconds.is_finite() || seconds <= 0.0 {
        return 0;
    }
    let frames = (seconds * VIEWER_TIMELINE_FPS).round();
    if frames >= Frame::MAX as f64 { Frame::MAX } else { frames as Frame }
}

/// Seconds for a whole timeline frame.
pub fn frames_to_seconds(frame: Frame) -> f64 {
    frame as f64 / VIEWER_TIMELINE_FPS
}

fn min_trim_frames() -> Frame {
    (MIN_TRIM_SECONDS * VIEWER_TIMELINE_FPS).ceil().max(1.0) as Frame
}

fn source_frames(duration_seconds: f64) -> Frame {
    seconds_to_frame(duration_seconds).max(1)
}

/// Maps the trim interval in seconds to whole-frame bounds inside the source.
fn trim_frames(trim: (f64, f64), source_frames: Frame) -> (Frame, Frame) {
    let source_frames = source_frames.max(1);
    let min_duration = min_trim_frames().clamp(1, source_frames);
    let start = seconds_to_frame(trim.0).clamp(0, source_frames.saturating_sub(min_duration));
    let end = seconds_to_frame(trim.1).clamp(start.saturating_add(min_duration), source_frames);
    (start, end)
}

fn clip_for(source_frames: Frame, trim: (f64, f64)) -> TimelineClip {
    let source_frames = source_frames.max(1);
    let (start, end) = trim_frames(trim, source_frames);
    TimelineClip::new(clip_id(), track_id(), start, end - start)
        .label("Source")
        .source_in(start)
        .source_length(source_frames)
        .min_duration(min_trim_frames().clamp(1, source_frames))
}

fn fresh_state(source_frames: Frame, trim: (f64, f64)) -> TimelineState {
    let mut state = TimelineState::new();
    state.set_fps(VIEWER_TIMELINE_FPS);
    // Viewer trims are free-form; snapping to the playhead or grid would pull a trim edge away
    // from the pointer.
    state.set_snap_config(SnapConfig::default().enabled(false));
    state.set_zoom_limits(MIN_PX_PER_FRAME, MAX_PX_PER_FRAME);
    state.add_track(TimelineTrack::new(track_id(), "Source").height(VIEWER_TIMELINE_LANE_HEIGHT));
    state.add_clip(clip_for(source_frames, trim));
    state
}

fn sync_clip(state: &mut TimelineState, source_frames: Frame, trim: (f64, f64)) {
    let desired = clip_for(source_frames, trim);
    let same = state.clip(&clip_id()).is_some_and(|clip| {
        clip.id == desired.id
            && clip.track_id == desired.track_id
            && clip.label == desired.label
            && clip.start == desired.start
            && clip.duration == desired.duration
            && clip.source_in == desired.source_in
            && clip.source_length == desired.source_length
            && clip.min_duration == desired.min_duration
    });
    if !same {
        state.add_clip(desired);
    }
}

fn clip_timing(state: &TimelineState) -> Option<TrimTiming> {
    let clip = state.clip(&clip_id())?;
    Some(TrimTiming { start: frames_to_seconds(clip.start), end: frames_to_seconds(clip.end()) })
}

/// Trim bounds read back from Rune's timeline for the viewer's renderer.
#[derive(Clone, Debug, Default)]
pub struct ViewerTimelineReadout {
    pub start_x: f32,
    pub end_x: f32,
    pub playhead_x: f32,
    pub ticks: Vec<RulerTick>,
    pub visible_frames: (Frame, Frame),
    pub source_frames: Frame,
    pub start_frame: Frame,
    pub end_frame: Frame,
    pub playhead_frame: Frame,
    pub lane_width: f32,
}

/// Trim timing in seconds after a preview, commit or cancel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrimTiming {
    pub start: f64,
    pub end: f64,
}

/// Result of releasing a trim handle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TrimCommit {
    Committed(TrimTiming),
    Rejected(TrimTiming),
}

struct Inner {
    state: TimelineState,
    clip_key: String,
    source_frames: Frame,
    initialized: bool,
    lane_width: f32,
    lane_height: f32,
    trim_seconds: (f64, f64),
    active_trim: Option<bool>,
    active_origin_trim: Option<(f64, f64)>,
}

impl Inner {
    fn new() -> Self {
        Self {
            state: TimelineState::new(),
            clip_key: String::new(),
            source_frames: 0,
            initialized: false,
            lane_width: DEFAULT_LANE_WIDTH,
            lane_height: VIEWER_TIMELINE_LANE_HEIGHT,
            trim_seconds: (0.0, 0.0),
            active_trim: None,
            active_origin_trim: None,
        }
    }
}

/// The viewer's Rune timeline model and viewport for one open clip or filmstrip scene.
pub struct ViewerTimeline {
    inner: RefCell<Inner>,
}

impl Default for ViewerTimeline {
    fn default() -> Self {
        Self { inner: RefCell::new(Inner::new()) }
    }
}

impl ViewerTimeline {
    /// Clears the model when the viewer closes or changes to another clip.
    pub fn reset(&mut self) {
        *self.inner.get_mut() = Inner::new();
    }

    /// Last measured lane width, used by state updates outside the render pass.
    pub fn lane_width(&self) -> f32 {
        self.inner.borrow().lane_width
    }

    /// Current playhead in timeline frames.
    pub fn playhead_frame(&self) -> Frame {
        let inner = self.inner.borrow();
        if inner.initialized { inner.state.playhead() } else { 0 }
    }

    /// Current committed clip bounds `(start, end)` in timeline frames, for tests.
    #[cfg(test)]
    pub fn clip_bounds(&self) -> Option<(Frame, Frame)> {
        let inner = self.inner.borrow();
        if !inner.initialized {
            return None;
        }
        inner.state.clip(&clip_id()).map(|clip| (clip.start, clip.end()))
    }

    /// Whether a trim drag transaction is in flight.
    #[cfg(test)]
    pub fn is_dragging(&self) -> bool {
        self.inner.borrow().state.phase().is_dragging_clip()
    }

    /// Reconciles Rune's clip, viewport, playhead and ruler with the current viewer state and
    /// returns the geometry the filmstrip renderer needs.
    pub fn sync(
        &self,
        clip_key: &str,
        duration_seconds: f64,
        trim: (f64, f64),
        lane_width: f32,
        lane_height: f32,
        playhead_seconds: f64,
    ) -> ViewerTimelineReadout {
        let width = if lane_width.is_finite() && lane_width > 0.0 {
            lane_width
        } else {
            DEFAULT_LANE_WIDTH
        };
        let height = if lane_height.is_finite() && lane_height > 0.0 {
            lane_height
        } else {
            VIEWER_TIMELINE_LANE_HEIGHT
        };
        let source_frames = source_frames(duration_seconds);
        let mut inner = self.inner.borrow_mut();
        let recreate = !inner.initialized
            || inner.clip_key != clip_key
            || inner.source_frames != source_frames;
        if recreate {
            inner.state = fresh_state(source_frames, trim);
            inner.clip_key.clear();
            inner.clip_key.push_str(clip_key);
            inner.source_frames = source_frames;
            inner.initialized = true;
            inner.trim_seconds = trim;
            inner.active_trim = None;
            inner.active_origin_trim = None;
        } else {
            inner.trim_seconds = trim;
            if !inner.state.phase().is_dragging_clip() {
                sync_clip(&mut inner.state, source_frames, trim);
            }
        }
        inner.lane_width = width;
        inner.lane_height = height;

        let ppf = f64::from(width) / source_frames.max(1) as f64;
        let viewport = inner.state.viewport();
        if viewport.viewport_size[0] != width
            || viewport.viewport_size[1] != height
            || (viewport.px_per_frame - ppf).abs() > 1e-12
            || inner.state.scroll_frame() != 0.0
        {
            inner.state.set_viewport_size([width, height]);
            inner.state.set_zoom_limits(ppf.min(MIN_PX_PER_FRAME), ppf.max(MAX_PX_PER_FRAME));
            inner.state.set_px_per_frame(ppf);
            inner.state.set_scroll_frame(0.0);
        }

        let playhead_frame = seconds_to_frame(playhead_seconds).clamp(0, source_frames.max(1));
        inner.state.set_playhead(playhead_frame);

        let (start_frame, end_frame) = trim_frames(trim, source_frames);
        let start_x = inner.state.frame_to_x(start_frame as f64).clamp(0.0, width);
        let end_x = inner.state.frame_to_x(end_frame as f64).clamp(0.0, width);
        let playhead_frame = inner.state.playhead();
        let playhead_x = inner.state.frame_to_x(playhead_frame as f64).clamp(0.0, width);
        let ticks = inner.state.visible_ruler_ticks();
        let visible_frames = inner.state.visible_frame_range(0.0);
        ViewerTimelineReadout {
            start_x,
            end_x,
            playhead_x,
            ticks,
            visible_frames,
            source_frames,
            start_frame,
            end_frame,
            playhead_frame,
            lane_width: width,
        }
    }

    /// Maps a lane-local x position to a source time in seconds. The caller syncs the lane
    /// width first so Rune's viewport scale is current.
    pub fn x_to_seconds(&self, x: f32) -> f64 {
        let inner = self.inner.borrow();
        if !inner.initialized {
            return 0.0;
        }
        frames_to_seconds(inner.state.x_to_frame(x))
    }

    /// Starts a trim drag on the committed source clip.
    pub fn begin_trim(&mut self, is_start: bool) -> bool {
        let inner = self.inner.get_mut();
        if !inner.initialized || inner.source_frames <= 0 {
            return false;
        }
        if inner.state.phase().is_dragging_clip() {
            let _ = inner.state.reject_drag(TimelineRejectReason::Cancelled);
        }
        let Some(anchor) = inner.state.clip(&clip_id()).map(|clip| clip.start) else {
            return false;
        };
        let kind = if is_start {
            TimelineDragKind::TrimStart { clip_id: clip_id(), ripple: false }
        } else {
            TimelineDragKind::TrimEnd { clip_id: clip_id(), ripple: false }
        };
        let started = inner.state.begin_drag(kind, anchor).is_ok();
        if started {
            inner.active_trim = Some(is_start);
            inner.active_origin_trim = Some(inner.trim_seconds);
        }
        started
    }

    /// Previews a trim drag from the cumulative pointer travel in pixels. The delta is clamped
    /// to the transaction's valid range so the edge stops at the minimum-duration or source
    /// boundary like the previous manual clamp did.
    pub fn preview_trim_pixels(&mut self, delta_px: f32) -> Option<TrimTiming> {
        let inner = self.inner.get_mut();
        let is_start = inner.active_trim?;
        if !inner.state.phase().is_dragging_clip() {
            return None;
        }
        let ppf = inner.state.px_per_frame();
        if !ppf.is_finite() || ppf <= 0.0 {
            return None;
        }
        let clip = inner.state.clip(&clip_id())?.clone();
        let source_len =
            clip.source_length.unwrap_or_else(|| clip.source_in.saturating_add(clip.duration));
        let (lo, hi) = if is_start {
            let lo = (-clip.start).max(-clip.source_in);
            let hi = (clip.duration - clip.min_duration).max(0);
            (lo, hi)
        } else {
            let lo = (clip.min_duration - clip.duration).min(0);
            let hi = source_len.saturating_sub(clip.source_in.saturating_add(clip.duration)).max(0);
            (lo, hi)
        };
        let raw_delta = f64::from(delta_px) / ppf;
        let clamped = raw_delta.clamp(lo as f64, hi.max(lo) as f64);
        let transaction = inner.state.preview_drag(clamped, None, false, None)?;
        match transaction {
            TimelineDragTransaction::Preview { preview, .. } if preview.is_valid() => {
                let start = preview.primary_diff.after_start;
                let end = start.saturating_add(preview.primary_diff.after_duration);
                Some(TrimTiming { start: frames_to_seconds(start), end: frames_to_seconds(end) })
            }
            _ => None,
        }
    }

    /// Commits the active trim drag through Rune's transaction. A rejected transaction returns
    /// the pre-drag trim so the caller can restore its in-memory edits.
    pub fn commit_trim(&mut self) -> Option<TrimCommit> {
        let inner = self.inner.get_mut();
        inner.active_trim.take()?;
        let origin = inner.active_origin_trim.take();
        let outcome = inner.state.commit_drag();
        match outcome {
            Some(TimelineDragTransaction::Commit { .. }) => {
                Some(TrimCommit::Committed(clip_timing(&inner.state)?))
            }
            _ => {
                let timing = origin
                    .map(|(start, end)| TrimTiming { start, end })
                    .or_else(|| clip_timing(&inner.state))?;
                Some(TrimCommit::Rejected(timing))
            }
        }
    }

    /// Rejects and rolls back the active trim drag, returning the pre-drag trim.
    pub fn cancel_trim(&mut self) -> Option<TrimTiming> {
        let inner = self.inner.get_mut();
        inner.active_trim.take()?;
        if inner.state.phase().is_dragging_clip() {
            let _ = inner.state.reject_drag(TimelineRejectReason::Cancelled);
        }
        inner
            .active_origin_trim
            .take()
            .map(|(start, end)| TrimTiming { start, end })
            .or_else(|| clip_timing(&inner.state))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rune_timeline_maps_frames_ticks_and_trim_bounds() {
        let timeline = ViewerTimeline::default();
        let readout = timeline.sync("clip-a", 4.0, (1.0, 3.0), 1000.0, 52.0, 2.0);
        assert_eq!(readout.source_frames, 4000);
        assert_eq!((readout.start_frame, readout.end_frame), (1000, 3000));
        assert!((readout.start_x - 250.0).abs() < 0.01);
        assert!((readout.end_x - 750.0).abs() < 0.01);
        assert!((readout.playhead_x - 500.0).abs() < 0.01);
        assert_eq!(readout.playhead_frame, 2000);
        assert!(readout.ticks.iter().any(|tick| tick.major && tick.frame == 0));
        assert!(readout.ticks.len() > 4, "ruler ticks come from Rune's timeline math");
        assert!(readout.visible_frames.0 <= 1000 && readout.visible_frames.1 >= 3000);
        assert_eq!(timeline.clip_bounds(), Some((1000, 3000)));
        assert!(!timeline.is_dragging());
    }

    #[test]
    fn trim_drag_commits_through_rune_transaction_and_clamps() {
        let mut timeline = ViewerTimeline::default();
        let _ = timeline.sync("clip-a", 4.0, (1.0, 3.0), 1000.0, 52.0, 1.0);
        assert!(timeline.begin_trim(true));
        assert!(timeline.is_dragging());
        // 0.25 px per frame: 250px moves the start edge by 1 second.
        let preview = timeline.preview_trim_pixels(250.0).expect("valid preview");
        assert!((preview.start - 2.0).abs() < 0.001);
        assert!((preview.end - 3.0).abs() < 0.001);
        // Past the minimum duration the transaction preview clamps at the boundary.
        let clamped = timeline.preview_trim_pixels(2000.0).expect("clamped preview");
        assert!((clamped.start - 2.97).abs() < 0.001);
        assert!((clamped.end - 3.0).abs() < 0.001);
        let TrimCommit::Committed(committed) = timeline.commit_trim().expect("commit result")
        else {
            panic!("a clamped, valid trim preview commits");
        };
        assert!((committed.start - 2.97).abs() < 0.001);
        assert!((committed.end - 3.0).abs() < 0.001);
        assert!(!timeline.is_dragging());
        assert_eq!(timeline.clip_bounds(), Some((2970, 3000)));

        let _ = timeline.sync("clip-a", 4.0, (1.0, 3.0), 1000.0, 52.0, 1.0);
        assert!(timeline.begin_trim(false));
        let clamped_end = timeline.preview_trim_pixels(1000.0).expect("clamped end");
        assert!((clamped_end.start - 1.0).abs() < 0.001);
        assert!((clamped_end.end - 4.0).abs() < 0.001);
        assert!(matches!(timeline.commit_trim(), Some(TrimCommit::Committed(_))));
        assert_eq!(timeline.clip_bounds(), Some((1000, 4000)));
    }

    #[test]
    fn trim_cancel_restores_origin_without_touching_clip() {
        let mut timeline = ViewerTimeline::default();
        let _ = timeline.sync("clip-a", 4.0, (1.0, 3.0), 1000.0, 52.0, 1.0);
        assert!(timeline.begin_trim(true));
        let _ = timeline.preview_trim_pixels(125.0).expect("valid preview");
        let restored = timeline.cancel_trim().expect("cancel result");
        assert!((restored.start - 1.0).abs() < 0.001);
        assert!((restored.end - 3.0).abs() < 0.001);
        assert_eq!(timeline.clip_bounds(), Some((1000, 3000)));
        assert!(!timeline.is_dragging());
    }

    #[test]
    fn sync_follows_edit_changes_and_playhead_within_rune_model() {
        let timeline = ViewerTimeline::default();
        let first = timeline.sync("clip-a", 4.0, (0.0, 4.0), 500.0, 52.0, 0.0);
        assert_eq!(timeline.clip_bounds(), Some((0, 4000)));
        assert_eq!(first.playhead_frame, 0);
        let second = timeline.sync("clip-a", 4.0, (0.5, 2.5), 500.0, 52.0, 1.0);
        assert_eq!(timeline.clip_bounds(), Some((500, 2500)));
        assert!((second.start_x - 62.5).abs() < 0.01);
        assert!((second.end_x - 312.5).abs() < 0.01);
        assert!((second.playhead_x - 125.0).abs() < 0.01);
        assert_eq!(second.playhead_frame, 1000);
        assert!(timeline.x_to_seconds(250.0) > 1.99 && timeline.x_to_seconds(250.0) < 2.01);
    }
}
