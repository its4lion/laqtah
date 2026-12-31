//! The editor's native preview: a decode thread that keeps the frame at the playhead in a
//! shared `rune::Pixels`, which the view draws like any other picture.
//!
//! One editor project can reference the primary recording plus extra library clips. The
//! worker keeps one player for the source under the playhead and swaps it at segment
//! boundaries, so multi-clip timelines preview without decoding every source at once.

use laqtah_contract::{EditModel, PreparedClip};
use laqtah_media::playback::{Picture, Player, TimelineAudio, TimelineClip};
use rune::Pixels;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    time::{Duration, Instant},
};

/// What the view asks the preview thread to do.
pub enum Command {
    Play,
    Pause,
    Seek(f64),
    SetEdits(EditModel),
    AddSource(PreparedClip),
    Volume(f32),
}

/// The state the view reads while the preview thread works.
struct Shared {
    pixels: Pixels,
    position: Mutex<f64>,
    playing: Mutex<bool>,
    error: Mutex<Option<String>>,
    /// Bumped when the picture, transport or error changes.
    generation: Mutex<u64>,
}

impl Shared {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            pixels: Pixels::new(),
            position: Mutex::new(0.0),
            playing: Mutex::new(false),
            error: Mutex::new(None),
            generation: Mutex::new(0),
        })
    }
}

/// The preview of one edit: its frames, decoded in the background.
pub struct Preview {
    shared: Arc<Shared>,
    commands: Option<Sender<Command>>,
    cancel: Arc<AtomicBool>,
}

impl Preview {
    /// Opens the editor's primary clip and saved edits at the start of the edited timeline.
    pub fn open(clip: PreparedClip, edits: EditModel) -> Self {
        let shared = Shared::new();
        let (sender, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let worker_shared = shared.clone();
        let worker = std::thread::Builder::new().name("clip-preview".into()).spawn(move || {
            worker_loop(worker_shared, receiver, clip, edits, &stop);
        });
        if let Err(error) = worker {
            report_error(&shared, format!("Could not start playback: {error}"));
        }
        Self { shared, commands: Some(sender), cancel }
    }

    /// The picture at the playhead.
    pub fn pixels(&self) -> &Pixels {
        &self.shared.pixels
    }

    /// Where the playhead is, in timeline seconds.
    pub fn position(&self) -> f64 {
        *self.shared.position.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Whether the preview is playing.
    pub fn playing(&self) -> bool {
        *self.shared.playing.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// What the decoder or the audio sink complained about.
    pub fn error(&self) -> Option<String> {
        self.shared.error.lock().unwrap_or_else(|error| error.into_inner()).clone()
    }

    /// Counts the frames that landed, so the view can tell a new frame from the last one.
    pub fn generation(&self) -> u64 {
        *self.shared.generation.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub fn play(&self) {
        self.send(Command::Play);
    }

    pub fn pause(&self) {
        self.send(Command::Pause);
    }

    /// Moves the playhead, in timeline seconds.
    pub fn seek(&self, seconds: f64) {
        self.send(Command::Seek(seconds));
    }

    pub fn set_edits(&self, edits: EditModel) {
        self.send(Command::SetEdits(edits));
    }

    /// Makes an extra library clip's prepared media available to the preview.
    pub fn add_source(&self, clip: PreparedClip) {
        self.send(Command::AddSource(clip));
    }

    pub fn set_volume(&self, volume: f32) {
        self.send(Command::Volume(volume));
    }

    fn send(&self, command: Command) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(command);
        }
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        // Let the worker release its decoders off the UI thread.
        self.cancel.store(true, Ordering::Relaxed);
        self.commands = None;
    }
}

fn report_error(shared: &Shared, message: String) {
    *shared.error.lock().unwrap_or_else(|error| error.into_inner()) = Some(message);
    *shared.generation.lock().unwrap_or_else(|error| error.into_inner()) += 1;
}

/// Maps a timeline moment to a kept segment, the source moment inside it (or `None` inside a
/// leading/internal gap) and the span's content start on the timeline.
fn locate(
    spans: &[laqtah_contract::EditSegment],
    seconds: f64,
    total: f64,
) -> (usize, Option<f64>, f64) {
    let video_total: f64 = spans.iter().map(|span| span.gap_before.max(0.0) + span.length()).sum();
    let seconds = seconds.clamp(0.0, total.max(0.0));
    if video_total + 1e-6 < total && seconds >= video_total - 1e-9 {
        return (spans.len(), None, video_total);
    }
    let mut cursor = 0.0;
    let mut last = (0, None, 0.0);
    for (index, span) in spans.iter().enumerate() {
        let content_start = cursor + span.gap_before.max(0.0);
        let length = span.length();
        let content_end = content_start + length;
        if seconds < content_start {
            return (index, None, content_start);
        }
        if seconds < content_end || index + 1 == spans.len() {
            let local = (seconds - content_start).clamp(0.0, length);
            return (index, Some(span.source_at(local)), content_start);
        }
        cursor = content_end;
        last = (index, Some(span.source_at(length)), content_start);
    }
    last
}

/// Whether the span needs the wall-clock timeline driver rather than the player's own one.
fn span_needs_clock(span: &laqtah_contract::EditSegment) -> bool {
    span.is_freeze() || span.reverse || (span.speed - 1.0).abs() > 1e-6
}

fn source_clip_id(edits: &EditModel, source: u16) -> Option<String> {
    if source == 0 {
        Some(edits.clip_id.clone())
    } else {
        edits.sources.get(usize::from(source) - 1).cloned()
    }
}

fn track_edit_for(
    edits: &EditModel,
    source: u16,
    stream_index: u32,
) -> Option<&laqtah_contract::TrackEdit> {
    if source == 0 {
        edits.tracks.iter().find(|track| track.stream_index == stream_index)
    } else {
        None
    }
}

/// Resolves the current edit into scheduled timeline audio clips. Linked audio is derived
/// from the video spans (including their speed, reverse, mute and per-track mix state);
/// detached audio uses its independent clips. Freeze spans stay silent, matching the export
/// graph.
fn timeline_mixer_clips(
    edits: &EditModel,
    sources: &HashMap<String, PreparedClip>,
) -> Vec<TimelineClip> {
    let mut clips = Vec::new();
    let total = edits.duration();
    let global_fade_in = edits.settings.fade_in;
    let global_fade_out = edits.settings.fade_out;
    if edits.audio_detached {
        for clip in &edits.audio_clips {
            let settings = track_edit_for(edits, clip.source, clip.stream_index);
            if settings.is_some_and(|track| track.muted) {
                continue;
            }
            let source_id = if clip.source == 0 {
                edits.clip_id.clone()
            } else {
                let Some(id) = edits.sources.get(usize::from(clip.source) - 1) else {
                    continue;
                };
                id.clone()
            };
            let Some(prepared) = sources.get(&source_id) else { continue };
            let Some(track) =
                prepared.tracks.iter().find(|track| track.stream_index == clip.stream_index)
            else {
                continue;
            };
            if track.audio_path.is_empty() {
                continue;
            }
            clips.push(TimelineClip {
                path: PathBuf::from(&track.audio_path),
                start: clip.start,
                end: clip.end,
                source_start: clip.source_start,
                source_end: clip.source_end,
                speed: clip.speed,
                reverse: clip.reverse,
                volume: clip.volume,
                track_volume: settings.map(|track| track.volume).unwrap_or(1.0),
                track_keyframes: settings.map(|track| track.keyframes.clone()).unwrap_or_default(),
                mono: settings.is_some_and(|track| track.mono),
                fade_in: clip.fade_in,
                fade_out: clip.fade_out,
                transition_fade_in: clip.transition_fade_in,
                transition_fade_out: clip.transition_fade_out,
                global_fade_in,
                global_fade_out,
                timeline_total: total,
            });
        }
        return clips;
    }
    let spans = edits.spans();
    let mut cursor = 0.0;
    for (index, span) in spans.iter().enumerate() {
        cursor += span.gap_before.max(0.0);
        let timeline_start = cursor;
        let length = span.length();
        cursor += length;
        if span.is_freeze() {
            continue;
        }
        let transition_fade_in = laqtah_contract::transition_fade_in(&spans, index) as f32;
        let transition_fade_out = laqtah_contract::transition_fade_out(&spans, index) as f32;
        let source_id = if span.source == 0 {
            edits.clip_id.clone()
        } else {
            let Some(id) = edits.sources.get(usize::from(span.source) - 1) else {
                continue;
            };
            id.clone()
        };
        let Some(prepared) = sources.get(&source_id) else { continue };
        for track in &prepared.tracks {
            let settings = track_edit_for(edits, span.source, track.stream_index);
            if settings.is_some_and(|track| track.muted) || track.audio_path.is_empty() {
                continue;
            }
            clips.push(TimelineClip {
                path: PathBuf::from(&track.audio_path),
                start: timeline_start,
                end: timeline_start + length,
                source_start: span.start,
                source_end: span.end,
                speed: span.speed,
                reverse: span.reverse,
                volume: span.volume,
                track_volume: settings.map(|track| track.volume).unwrap_or(1.0),
                track_keyframes: settings.map(|track| track.keyframes.clone()).unwrap_or_default(),
                mono: settings.is_some_and(|track| track.mono),
                fade_in: span.fade_in,
                fade_out: span.fade_out,
                transition_fade_in,
                transition_fade_out,
                global_fade_in,
                global_fade_out,
                timeline_total: total,
            });
        }
    }
    clips
}

/// Whether two span lists have the same timing structure for the decoder worker. Picture
/// transforms and linked audio envelopes are applied by the view/mixer without reopening the
/// decoder or restarting playback.
fn same_decoder_structure(
    a: &[laqtah_contract::EditSegment],
    b: &[laqtah_contract::EditSegment],
) -> bool {
    a.len() == b.len()
        && a.iter().zip(b.iter()).all(|(a, b)| {
            a.start == b.start
                && a.end == b.end
                && a.source == b.source
                && a.gap_before == b.gap_before
                && a.speed == b.speed
                && a.reverse == b.reverse
                && a.transition == b.transition
                && a.transition_seconds == b.transition_seconds
        })
}

fn span_audio_settings(spans: &[laqtah_contract::EditSegment]) -> Vec<(f32, f32, f32)> {
    spans.iter().map(|span| (span.volume, span.fade_in, span.fade_out)).collect()
}

struct Worker {
    shared: Arc<Shared>,
    sources: HashMap<String, PreparedClip>,
    edits: EditModel,
    spans: Vec<laqtah_contract::EditSegment>,
    total: f64,
    player: Option<Player>,
    player_clip: Option<String>,
    audio_mixer: Option<TimelineAudio>,
    segment: usize,
    segment_base: f64,
    timeline_position: f64,
    wants_play: bool,
    in_gap: bool,
    pending_seek: Option<f64>,
    clock_started: Option<Instant>,
    clock_base: f64,
    volume: f32,
    error: Option<String>,
    published: Option<Arc<Picture>>,
    published_black: bool,
}

impl Worker {
    fn span(&self) -> Option<laqtah_contract::EditSegment> {
        self.spans.get(self.segment).copied()
    }

    /// Drops the player, used when the playhead moves to another clip's segment.
    fn drop_player(&mut self) {
        self.player = None;
        self.player_clip = None;
    }

    fn update_mixer_clips(&mut self) {
        let clips = timeline_mixer_clips(&self.edits, &self.sources);
        if clips.is_empty() {
            self.audio_mixer = None;
            return;
        }
        if let Some(mixer) = &mut self.audio_mixer {
            mixer.update(clips, self.total);
            mixer.set_volume(self.volume);
        }
    }

    fn ensure_mixer(&mut self) -> bool {
        let clips = timeline_mixer_clips(&self.edits, &self.sources);
        if clips.is_empty() {
            self.audio_mixer = None;
            return false;
        }
        if let Some(mixer) = &mut self.audio_mixer {
            mixer.update(clips, self.total);
            mixer.set_volume(self.volume);
            return true;
        }
        match TimelineAudio::new(clips, self.total) {
            Ok(mut mixer) => {
                mixer.set_volume(self.volume);
                self.audio_mixer = Some(mixer);
                true
            }
            Err(error) => {
                self.error = Some(format!("{error:#}"));
                false
            }
        }
    }

    fn start_mixer_at(&mut self, seconds: f64) {
        if self.ensure_mixer()
            && let Some(mixer) = &mut self.audio_mixer
            && let Err(error) = mixer.play_at(seconds)
        {
            self.error = Some(format!("{error:#}"));
        }
    }

    fn seek_mixer(&mut self, seconds: f64, play: bool) {
        if play {
            self.start_mixer_at(seconds);
        } else {
            self.update_mixer_clips();
            if let Some(mixer) = &mut self.audio_mixer {
                mixer.seek(seconds);
                mixer.pause();
            }
        }
    }

    fn pause_mixer(&mut self) {
        if let Some(mixer) = &mut self.audio_mixer {
            mixer.pause();
        }
    }

    fn finish_playback(&mut self, position: f64) {
        self.timeline_position = position.clamp(0.0, self.total.max(0.0));
        self.wants_play = false;
        self.clock_started = None;
        if let Some(player) = &mut self.player {
            player.pause();
        }
        self.drop_player();
        self.pause_mixer();
    }

    /// Whether the preview is advancing, either through the player clock or a span's own
    /// timeline clock for speed, reverse and freeze spans.
    fn is_playing(&self) -> bool {
        (self.wants_play && self.clock_started.is_some())
            || self.player.as_ref().is_some_and(Player::playing)
    }

    /// The playhead right now, taking an active timeline clock into account.
    fn current_position(&self) -> f64 {
        if let Some(started) = self.clock_started {
            return (self.clock_base + started.elapsed().as_secs_f64()).clamp(0.0, self.total);
        }
        self.refresh_position_from_player()
    }

    /// Makes sure the player at the current segment is open for its source clip.
    fn ensure_player(&mut self, source_seconds: f64, play: bool) -> bool {
        let Some(span) = self.span() else { return false };
        let clocked = span_needs_clock(&span);
        let Some(clip_id) = source_clip_id(&self.edits, span.source) else {
            self.error = Some("The edit references an unknown clip.".into());
            self.drop_player();
            return false;
        };
        let Some(clip) = self.sources.get(&clip_id).cloned() else {
            self.error = Some("Preparing clip…".into());
            self.drop_player();
            return false;
        };
        self.error = None;
        let mut opened_here = false;
        if self.player_clip.as_deref() != Some(clip_id.as_str()) || self.player.is_none() {
            self.drop_player();
            match Player::open_at(clip, source_seconds) {
                Ok(player) => {
                    let mut player = player;
                    player.set_volume(self.volume);
                    self.player = Some(player);
                    self.player_clip = Some(clip_id);
                    opened_here = true;
                }
                Err(error) => {
                    self.error = Some(format!("{error:#}"));
                    return false;
                }
            }
        }
        if play {
            self.wants_play = true;
        }
        let Some(player) = self.player.as_mut() else { return false };
        if clocked {
            // Speed, reverse and freeze spans are driven by their own wall clock; the player
            // only supplies still frames at the mapped source position.
            if player.playing() {
                player.pause();
            }
            if !opened_here && let Err(error) = player.seek(source_seconds) {
                player.error = Some(format!("{error:#}"));
                return false;
            }
            player.error = None;
            self.clock_started = None;
            if play {
                self.clock_base = self.timeline_position;
                self.clock_started = Some(Instant::now());
            }
            return true;
        }
        self.clock_started = None;
        if play {
            if player.playing() {
                player.pause();
            }
            if !opened_here && let Err(error) = player.seek(source_seconds) {
                player.error = Some(format!("{error:#}"));
                return false;
            }
            if let Err(error) = player.play_silent() {
                player.error = Some(format!("{error:#}"));
                return false;
            }
            player.error = None;
        } else {
            if !opened_here
                && !player.playing()
                && let Err(error) = player.seek(source_seconds)
            {
                player.error = Some(format!("{error:#}"));
                return false;
            }
            player.error = None;
        }
        true
    }

    fn refresh_position_from_player(&self) -> f64 {
        let Some(player) = &self.player else { return self.timeline_position };
        let Some(span) = self.span() else { return self.timeline_position };
        if span_needs_clock(&span) {
            return self.timeline_position;
        }
        let source = player.position();
        let local = span
            .local_time(source)
            .unwrap_or_else(|| if source >= span.end - 0.001 { span.length() } else { 0.0 });
        (self.segment_base + local).clamp(0.0, self.total)
    }

    /// Reconciles the decoder with the latest queued position. A batch of edit updates and
    /// seeks therefore opens the decoder once at the final position instead of restarting it
    /// for every pointer move.
    fn flush_pending(&mut self) {
        let Some(position) = self.pending_seek.take() else { return };
        self.timeline_position = position.clamp(0.0, self.total.max(0.0));
        self.clock_started = None;
        let (segment, source, base) = locate(&self.spans, self.timeline_position, self.total);
        self.segment = segment;
        self.segment_base = base;
        if let Some(player) = self.player.as_mut() {
            player.pause();
        }
        if let Some(source) = source {
            self.in_gap = false;
            let play = self.wants_play;
            self.ensure_player(source, play);
        } else {
            self.in_gap = true;
            self.drop_player();
            if self.wants_play {
                self.clock_base = self.timeline_position;
                self.clock_started = Some(Instant::now());
            }
        }
        let play = self.wants_play;
        let position = self.timeline_position;
        self.seek_mixer(position, play);
    }

    fn handle(&mut self, command: Command) {
        match command {
            Command::Play => {
                self.flush_pending();
                if self.timeline_position >= self.total - 0.02 {
                    self.timeline_position = 0.0;
                }
                self.wants_play = true;
                let (segment, source, base) =
                    locate(&self.spans, self.timeline_position, self.total);
                self.segment = segment;
                self.segment_base = base;
                self.clock_started = None;
                if let Some(source) = source {
                    self.in_gap = false;
                    self.ensure_player(source, true);
                } else {
                    self.in_gap = true;
                    self.drop_player();
                    self.clock_base = self.timeline_position;
                    self.clock_started = Some(Instant::now());
                }
                let stereo_position = self.timeline_position;
                self.start_mixer_at(stereo_position);
            }
            Command::Pause => {
                self.flush_pending();
                let position = self.current_position();
                self.wants_play = false;
                self.clock_started = None;
                if let Some(player) = self.player.as_mut() {
                    player.pause();
                }
                self.pause_mixer();
                self.timeline_position = position.clamp(0.0, self.total.max(0.0));
            }
            Command::Seek(seconds) => {
                let was_playing = self.is_playing();
                let target = seconds.clamp(0.0, self.total.max(0.0));
                self.timeline_position = target;
                self.clock_started = None;
                self.wants_play = was_playing;
                self.pending_seek = Some(target);
            }
            Command::Volume(volume) => {
                self.volume = volume.clamp(0.0, 1.0);
                if let Some(player) = self.player.as_mut() {
                    player.set_volume(self.volume);
                }
                if let Some(mixer) = &mut self.audio_mixer {
                    mixer.set_volume(self.volume);
                }
            }
            Command::SetEdits(next) => {
                let next_spans = next.spans();
                let next_total = next.duration();
                let old_detached = self.edits.audio_detached;
                let old_audio = self.edits.audio_clips.clone();
                let old_tracks = self.edits.tracks.clone();
                let old_clip_id = self.edits.clip_id.clone();
                let old_fades = (self.edits.settings.fade_in, self.edits.settings.fade_out);
                let old_span_audio = span_audio_settings(&self.spans);
                let new_span_audio = span_audio_settings(&next_spans);
                // Map the current position through the old spans before swapping in the new
                // edit; otherwise stale segment indices/base mix with the new spans.
                let was_playing = self.wants_play && self.is_playing();
                let position = self.current_position();
                let structure_same = same_decoder_structure(&self.spans, &next_spans)
                    && (next_total - self.total).abs() < 1e-9
                    && self.timeline_position <= next_total + 1e-9;
                self.edits = next;
                self.spans = next_spans;
                self.total = next_total;
                let audio_changed = old_audio != self.edits.audio_clips
                    || old_tracks != self.edits.tracks
                    || old_detached != self.edits.audio_detached
                    || old_fades != (self.edits.settings.fade_in, self.edits.settings.fade_out)
                    || old_span_audio != new_span_audio;
                if structure_same {
                    if self.wants_play && self.audio_mixer.is_none() {
                        let at = position.clamp(0.0, self.total.max(0.0));
                        self.start_mixer_at(at);
                    } else if audio_changed {
                        self.update_mixer_clips();
                    }
                    if self.edits.clip_id != old_clip_id {
                        // Primary clip changed: reopen on the next pass.
                        self.drop_player();
                    }
                } else {
                    self.clock_started = None;
                    if let Some(player) = self.player.as_mut() {
                        player.pause();
                    }
                    self.update_mixer_clips();
                    self.pause_mixer();
                    let position = position.clamp(0.0, self.total.max(0.0));
                    self.timeline_position = position;
                    self.wants_play = was_playing;
                    self.pending_seek = Some(position);
                }
            }
            Command::AddSource(clip) => {
                let id = clip.clip_id.clone();
                self.sources.insert(id.clone(), clip);
                if self.player_clip.as_deref() == Some(id.as_str()) {
                    self.drop_player();
                }
                if self.player.is_none() && !self.in_gap {
                    self.pending_seek = None;
                    let (segment, source, base) =
                        locate(&self.spans, self.timeline_position, self.total);
                    self.segment = segment;
                    self.segment_base = base;
                    if let Some(source) = source {
                        let play = self.wants_play;
                        self.ensure_player(source, play);
                    }
                }
                if self.wants_play && self.audio_mixer.is_none() {
                    let at = self.current_position();
                    self.start_mixer_at(at);
                } else {
                    self.update_mixer_clips();
                }
            }
        }
    }

    /// Advances the player and publishes the picture/transport. Ticks at the loop's pace.
    fn advance(&mut self) {
        if self.in_gap {
            self.advance_gap();
            return;
        }
        let Some(span) = self.span() else {
            self.in_gap = true;
            return;
        };
        let Some(clip_id) = source_clip_id(&self.edits, span.source) else { return };
        if self.player_clip.as_deref() != Some(clip_id.as_str()) {
            if self.player.is_none() {
                let (segment, source, base) =
                    locate(&self.spans, self.timeline_position, self.total);
                self.segment = segment;
                self.segment_base = base;
                if let Some(source) = source {
                    self.in_gap = false;
                    let play = self.wants_play;
                    self.ensure_player(source, play);
                } else {
                    self.in_gap = true;
                    self.clock_base = self.timeline_position;
                    self.clock_started = self.wants_play.then(Instant::now);
                }
            }
            return;
        }
        if self.player.is_none() {
            return;
        }
        if span_needs_clock(&span) {
            self.advance_clock(span);
        } else {
            let was_playing = self.player.as_ref().is_some_and(Player::playing);
            if let Some(player) = self.player.as_mut() {
                player.tick();
            }
            let now_playing = self.player.as_ref().is_some_and(Player::playing);
            let source = self.player.as_ref().map_or(0.0, Player::position);
            let reached_end = source >= span.end - 0.001;
            if was_playing && reached_end {
                if let Some(player) = self.player.as_mut() {
                    player.pause();
                }
                if self.segment + 1 < self.spans.len() {
                    let boundary = self.segment_base + span.length();
                    self.segment += 1;
                    self.timeline_position = boundary;
                    let next = self.spans[self.segment];
                    let gap = next.gap_before.max(0.0);
                    if gap > 0.001 {
                        self.segment_base = boundary + gap;
                        self.in_gap = true;
                        self.clock_base = boundary;
                        self.clock_started = self.wants_play.then(Instant::now);
                        self.drop_player();
                    } else {
                        self.segment_base = boundary;
                        self.in_gap = false;
                        let next_id = source_clip_id(&self.edits, next.source);
                        if next_id.as_deref() != Some(clip_id.as_str()) {
                            self.drop_player();
                        }
                        let play = self.wants_play;
                        self.ensure_player(next.source_at(0.0), play);
                    }
                } else {
                    let video_end = self.segment_base + span.length();
                    if self.total > video_end + 1e-6 {
                        self.timeline_position = video_end;
                        self.segment = self.spans.len();
                        self.segment_base = video_end;
                        self.in_gap = true;
                        self.clock_base = video_end;
                        self.clock_started = Some(Instant::now());
                        self.drop_player();
                    } else {
                        self.finish_playback(video_end);
                    }
                }
            } else if was_playing && now_playing {
                let local = span.local_time(source).unwrap_or((source - span.start).max(0.0));
                self.timeline_position = (self.segment_base + local).clamp(0.0, self.total);
            } else if was_playing && !now_playing {
                let end = (self.segment_base + span.length()).min(self.total);
                self.finish_playback(end);
            }
        }
        if self.player.is_none() && self.wants_play && !self.in_gap {
            // A missing source arrived or the previous clip ended; reopen at the playhead.
            let (segment, source, base) = locate(&self.spans, self.timeline_position, self.total);
            self.segment = segment;
            self.segment_base = base;
            if let Some(source) = source
                && self.timeline_position < self.total - 0.01
            {
                let play = self.wants_play;
                self.ensure_player(source, play);
            }
        }
    }

    /// Drives a speed, reverse or freeze span from wall time while the player supplies frames
    /// at the mapped source position. Forward speed streams decoded frames and drops/duplicates
    /// them against the mapped timestamp instead of restarting the decoder for every tick.
    fn advance_clock(&mut self, span: laqtah_contract::EditSegment) {
        let streamed_speed = !span.is_freeze() && !span.reverse && (span.speed - 1.0).abs() > 1e-6;
        if self.wants_play
            && let Some(started) = self.clock_started
        {
            let mut position = self.clock_base + started.elapsed().as_secs_f64();
            if position >= self.total {
                self.finish_playback(self.total);
                return;
            }
            let end_of_span = self.segment_base + span.length();
            if position >= end_of_span - 1e-6
                && self.segment + 1 >= self.spans.len()
                && self.total > end_of_span + 1e-6
            {
                self.timeline_position = end_of_span;
                self.segment = self.spans.len();
                self.segment_base = end_of_span;
                self.in_gap = true;
                self.clock_base = end_of_span;
                self.clock_started = Some(Instant::now());
                self.drop_player();
                return;
            }
            if position >= end_of_span - 1e-6 && self.segment + 1 < self.spans.len() {
                self.timeline_position = end_of_span;
                self.segment += 1;
                self.segment_base = end_of_span;
                self.clock_started = None;
                let next = self.spans[self.segment];
                let gap = next.gap_before.max(0.0);
                if gap > 0.001 {
                    self.segment_base = end_of_span + gap;
                    self.in_gap = true;
                    self.clock_base = end_of_span;
                    self.clock_started = self.wants_play.then(Instant::now);
                    self.drop_player();
                    return;
                }
                let next_id = source_clip_id(&self.edits, next.source);
                if let Some(clip_id) = source_clip_id(&self.edits, span.source)
                    && next_id.as_deref() != Some(clip_id.as_str())
                {
                    self.drop_player();
                }
                let play = self.wants_play;
                self.ensure_player(next.source_at(0.0), play);
                return;
            }
            position = position.min(self.total);
            self.timeline_position = position;
            let local = (position - self.segment_base).clamp(0.0, span.length());
            let target = span.source_at(local);
            if let Some(player) = self.player.as_mut() {
                if streamed_speed {
                    player.show_at(target);
                } else {
                    let drift = (player.position() - target).abs();
                    if (drift > 0.3 || (span.is_freeze() && drift > 1e-4))
                        && let Err(error) = player.seek(target)
                    {
                        player.error = Some(format!("{error:#}"));
                    }
                    player.tick();
                }
            }
        } else {
            let local = (self.timeline_position - self.segment_base).clamp(0.0, span.length());
            let target = span.source_at(local);
            if let Some(player) = self.player.as_mut() {
                if streamed_speed {
                    player.show_at(target);
                } else {
                    let drift = (player.position() - target).abs();
                    if (drift > 0.3 || (span.is_freeze() && drift > 1e-4))
                        && let Err(error) = player.seek(target)
                    {
                        player.error = Some(format!("{error:#}"));
                    }
                    player.tick();
                }
            }
        }
    }

    /// Holds a gap on a wall clock (black/silent in the preview), then opens the next span.
    /// After the last video span, the same clock holds any trailing audio-only timeline tail.
    fn advance_gap(&mut self) {
        let trailing = self.segment >= self.spans.len();
        let content_start = if trailing { self.total } else { self.segment_base };
        if self.wants_play {
            if self.clock_started.is_none() {
                self.clock_base = self.timeline_position;
                self.clock_started = Some(Instant::now());
            }
            let elapsed = self.clock_started.map_or(0.0, |started| started.elapsed().as_secs_f64());
            let position = self.clock_base + elapsed;
            if position >= content_start - 1e-6 {
                if trailing {
                    self.finish_playback(self.total);
                } else if let Some(span) = self.span() {
                    self.timeline_position = content_start.min(self.total);
                    self.in_gap = false;
                    self.clock_started = None;
                    let source = span.source_at(0.0);
                    let play = self.wants_play;
                    self.ensure_player(source, play);
                }
            } else {
                self.timeline_position = position.clamp(0.0, self.total);
            }
        } else {
            self.clock_started = None;
            self.timeline_position = self.timeline_position.clamp(0.0, self.total);
        }
    }

    fn publish(&mut self) {
        let position = self.timeline_position.clamp(0.0, self.total.max(0.0));
        let playing = self.is_playing();
        let audio_error = self.audio_mixer.as_ref().and_then(TimelineAudio::error);
        let error = self
            .player
            .as_ref()
            .and_then(|player| player.error.clone())
            .or(audio_error)
            .or_else(|| self.error.clone());
        let mut last_position =
            self.shared.position.lock().unwrap_or_else(|error| error.into_inner());
        let mut last_playing =
            self.shared.playing.lock().unwrap_or_else(|error| error.into_inner());
        let mut last_error = self.shared.error.lock().unwrap_or_else(|error| error.into_inner());
        let mut changed =
            *last_position != position || *last_playing != playing || *last_error != error;
        *last_position = position;
        *last_playing = playing;
        *last_error = error;
        drop((last_position, last_playing, last_error));
        if self.in_gap || self.player.is_none() {
            if !self.published_black {
                self.shared.pixels.set(1, 1, vec![0, 0, 0, 255]);
                self.published = None;
                self.published_black = true;
                changed = true;
            }
        } else {
            self.published_black = false;
            if let Some(player) = &self.player
                && let Some(picture) = &player.picture
                && !self.published.as_ref().is_some_and(|previous| Arc::ptr_eq(previous, picture))
            {
                publish(&self.shared, picture);
                self.published = Some(picture.clone());
                changed = true;
            }
        }
        if changed {
            *self.shared.generation.lock().unwrap_or_else(|error| error.into_inner()) += 1;
        }
    }
}

/// The decode thread: it owns the player(s) and publishes what the view shows. Positions in
/// the shared state are timeline seconds (kept spans played back-to-back).
fn worker_loop(
    shared: Arc<Shared>,
    commands: Receiver<Command>,
    clip: PreparedClip,
    edits: EditModel,
    cancel: &AtomicBool,
) {
    let mut sources = HashMap::new();
    sources.insert(clip.clip_id.clone(), clip);
    let spans = edits.spans();
    let total = edits.duration();
    let mut worker = Worker {
        shared,
        sources,
        edits,
        spans,
        total,
        player: None,
        player_clip: None,
        audio_mixer: None,
        segment: 0,
        segment_base: 0.0,
        timeline_position: 0.0,
        wants_play: false,
        in_gap: false,
        pending_seek: None,
        clock_started: None,
        clock_base: 0.0,
        volume: 1.0,
        error: None,
        published: None,
        published_black: false,
    };
    if let Some(first) = worker.span() {
        if first.gap_before > 0.001 {
            worker.in_gap = true;
            worker.segment_base = first.gap_before.max(0.0);
        } else {
            worker.ensure_player(first.start, false);
        }
    }
    while !cancel.load(Ordering::Relaxed) {
        match commands.recv_timeout(Duration::from_millis(16)) {
            Ok(command) => {
                worker.handle(command);
                // Coalesce rapid edit/seek gestures into one decoder update at the latest
                // position instead of building a backlog of seeks.
                while let Ok(command) = commands.try_recv() {
                    worker.handle(command);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        worker.flush_pending();
        worker.advance();
        worker.publish();
    }
}

/// Publishes the decoder's RGBA frame without changing channel order.
fn publish(shared: &Shared, picture: &Picture) {
    shared.pixels.set(picture.width, picture.height, picture.rgba.clone());
}

#[cfg(test)]
mod tests {
    use super::*;
    use laqtah_contract::EditSegment;

    #[test]
    fn locate_maps_speed_reverse_and_freeze_spans_to_source_time() {
        let spans = vec![
            EditSegment {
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
            EditSegment {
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
            EditSegment {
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
        let (segment, source, base) = locate(&spans, 1.0, 5.0);
        assert_eq!(segment, 0);
        assert!((base - 0.0).abs() < 1e-9);
        assert!((source.unwrap() - 4.0).abs() < 1e-9);
        let (segment, source, base) = locate(&spans, 3.0, 5.0);
        assert_eq!(segment, 1);
        assert!((base - 2.0).abs() < 1e-9);
        assert!((source.unwrap() - 2.0).abs() < 1e-9);
        let (segment, source, base) = locate(&spans, 4.5, 5.0);
        assert_eq!(segment, 2);
        assert!((base - 4.0).abs() < 1e-9);
        assert!((source.unwrap() - 4.0).abs() < 1e-9);

        let gapped = vec![
            EditSegment {
                start: 0.0,
                end: 2.0,
                source: 0,
                gap_before: 0.5,
                speed: 1.0,
                reverse: false,
                transition: laqtah_contract::TransitionKind::None,
                transition_seconds: 0.5,
                transform: Default::default(),
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
            },
            EditSegment {
                start: 0.0,
                end: 1.0,
                source: 0,
                gap_before: 1.0,
                speed: 1.0,
                reverse: false,
                transition: laqtah_contract::TransitionKind::None,
                transition_seconds: 0.5,
                transform: Default::default(),
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
            },
        ];
        let (segment, source, base) = locate(&gapped, 0.25, 4.5);
        assert_eq!(segment, 0);
        assert!(source.is_none());
        assert!((base - 0.5).abs() < 1e-9);
        let (segment, source, base) = locate(&gapped, 2.75, 4.5);
        assert_eq!(segment, 1);
        assert!(source.is_none());
        assert!((base - 3.5).abs() < 1e-9);
        let (segment, source, base) = locate(&gapped, 3.75, 4.5);
        assert_eq!(segment, 1);
        assert!((source.unwrap() - 0.25).abs() < 1e-9);
        assert!((base - 3.5).abs() < 1e-9);

        let tail = vec![EditSegment::new(0.0, 2.0)];
        let (segment, source, base) = locate(&tail, 3.0, 4.0);
        assert_eq!(segment, 1, "audio-only tail sits past the video spans");
        assert!(source.is_none());
        assert!((base - 2.0).abs() < 1e-9);
    }
}
