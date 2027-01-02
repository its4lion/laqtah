//! What the interface knows and how controller replies become what it shows.
//!
//! The state is plain data plus an action sender. Rendering never talks to a socket and the
//! controller bridge never touches the view, so both sides stay testable without a capture
//! session.

use crate::bridge::{Action, Bridge};
use crate::filmstrip::Filmstrip;
use crate::preview::Preview;
use crate::viewer_audio::ViewerAudio;
use crate::viewer_timeline::{
    TrimCommit, VIEWER_TIMELINE_LANE_HEIGHT, ViewerTimeline, ViewerTimelineReadout,
};
use chrono::Datelike;
use laqtah_contract::{
    AudioSourceKind, Capabilities, CaptureMode, CaptureState, CaptureStatus, ClipSummary,
    DesktopStatus, EditModel, EditorDraft, PreparedClip, RecordingChange, RecordingDefaults, Reply,
    SaveResult, SaveShortcut, UpdateStatus,
};
use laqtah_ipc::ui_instance::Target;
use laqtah_media::edits as edit_helpers;
use laqtah_media::hover::{HoverCache, HoverFrames};
use laqtah_storage::appearance::{
    AppearanceMode, AppearancePreferences, MotionChoice, PalettePreset, ThemeChoice,
};
use laqtah_storage::editor_layout::EditorLayoutPreferences;
use laqtah_storage::onboarding::OnboardingRecord;
use rune::{Image, ImageCache, Pixels};
use std::{
    cell::Cell,
    cmp::Ordering,
    collections::{HashMap, HashSet},
    path::Path,
    rc::Rc,
    sync::{Arc, mpsc::Sender},
    time::{Duration, Instant},
};

/// Serialized background writer for standalone drafts, so slider and typing commits never
/// block the interface thread on an fsync. Jobs run in order, so the newest draft wins.
fn draft_save_queue() -> &'static std::sync::mpsc::Sender<(std::path::PathBuf, EditorDraft)> {
    static QUEUE: std::sync::OnceLock<std::sync::mpsc::Sender<(std::path::PathBuf, EditorDraft)>> =
        std::sync::OnceLock::new();
    QUEUE.get_or_init(|| {
        let (sender, receiver) = std::sync::mpsc::channel::<(std::path::PathBuf, EditorDraft)>();
        let _ = std::thread::Builder::new().name("draft-save".into()).spawn(move || {
            while let Ok((root, draft)) = receiver.recv() {
                if let Err(error) = edit_helpers::save_draft(&root, &draft) {
                    eprintln!("laqtah: could not save draft {}: {error:#}", draft.draft_id);
                }
            }
        });
        sender
    })
}

/// The size the library's thumbnails are drawn at, in points. The controller makes the stills
/// 320 pixels wide, so this is the size that keeps them sharp on a 2x screen.
pub const THUMBNAIL_POINTS: f32 = 160.0;

/// How long the pointer must rest on a library card before its muted preview starts.
pub const HOVER_PREVIEW_DELAY: Duration = Duration::from_millis(400);

/// How often the hover preview advances through its small sampled frames.
const HOVER_FRAME_INTERVAL: Duration = Duration::from_millis(250);

/// How long viewer controls stay visible after pointer activity while a clip is playing.
const VIEWER_CONTROLS_HIDE_AFTER: f64 = 1.2;

/// How the library orders clips after the search and filters have run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LibrarySort {
    #[default]
    Newest,
    Oldest,
    Largest,
    Smallest,
    NameAsc,
    Game,
}

impl LibrarySort {
    pub const ALL: [LibrarySort; 6] = [
        LibrarySort::Newest,
        LibrarySort::Oldest,
        LibrarySort::Largest,
        LibrarySort::Smallest,
        LibrarySort::NameAsc,
        LibrarySort::Game,
    ];

    pub const LABELS: [&'static str; 6] =
        ["Newest", "Oldest", "Largest", "Smallest", "Name A–Z", "Game"];

    pub fn label(self) -> &'static str {
        Self::LABELS[self as usize]
    }
}

const MONTH_NAMES: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// One local calendar date, used to place library clips in date sections.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CivilDate {
    pub(crate) year: i32,
    pub(crate) month: u32,
    pub(crate) day: u32,
}

impl CivilDate {
    pub(crate) fn new(year: i32, month: u32, day: u32) -> Self {
        Self { year, month, day }
    }

    fn day_number(self) -> Option<i64> {
        chrono::NaiveDate::from_ymd_opt(self.year, self.month, self.day)
            .map(|date| i64::from(date.num_days_from_ce()))
    }
}

/// The date heading a filtered clip belongs to. Today, last week and last month are relative
/// to the local calendar; older clips keep their calendar month.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DateBucket {
    Today,
    LastWeek,
    LastMonth,
    Month { year: i32, month: u32 },
}

impl DateBucket {
    /// Section order: relative buckets first, then calendar months newest first.
    fn order(self) -> (u8, i64) {
        match self {
            Self::Today => (0, 0),
            Self::LastWeek => (1, 0),
            Self::LastMonth => (2, 0),
            Self::Month { year, month } => (3, -(i64::from(year) * 12 + i64::from(month))),
        }
    }

    pub(crate) fn label(self) -> String {
        match self {
            Self::Today => "Today".into(),
            Self::LastWeek => "Last week".into(),
            Self::LastMonth => "Last month".into(),
            Self::Month { year, month } => {
                let name =
                    MONTH_NAMES.get(month.saturating_sub(1) as usize).copied().unwrap_or("Unknown");
                format!("{name} {year}")
            }
        }
    }
}

/// Places a local calendar date in its date section relative to `today`.
pub(crate) fn date_bucket(date: CivilDate, today: CivilDate) -> DateBucket {
    let (Some(today), Some(date_number)) = (today.day_number(), date.day_number()) else {
        return DateBucket::Month { year: date.year, month: date.month };
    };
    match today - date_number {
        // A future timestamp can only come from clock skew; keep it in Today rather than
        // inventing a section after Today.
        ..=0 => DateBucket::Today,
        1..=7 => DateBucket::LastWeek,
        8..=30 => DateBucket::LastMonth,
        _ => DateBucket::Month { year: date.year, month: date.month },
    }
}

/// The local calendar date of a Unix timestamp.
fn local_date(unix: u64) -> CivilDate {
    i64::try_from(unix)
        .ok()
        .and_then(|seconds| chrono::DateTime::<chrono::Utc>::from_timestamp(seconds, 0))
        .map(|utc| utc.with_timezone(&chrono::Local))
        .map_or(CivilDate::new(1970, 1, 1), |local| {
            CivilDate::new(local.year(), local.month(), local.day())
        })
}

/// Seconds since the Unix epoch. The library uses one clock for dates and relative labels.
pub(crate) fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// The game a library card is filtered by. "No game" is a real, selectable filter rather than
/// an absence of filtering, and it always sorts last together with the game sort.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum GameFilter {
    #[default]
    All,
    Game(String),
    NoGame,
}

impl GameFilter {
    pub fn label(&self) -> String {
        match self {
            GameFilter::All => "All games".into(),
            GameFilter::Game(game) => game.clone(),
            GameFilter::NoGame => NO_GAME_LABEL.into(),
        }
    }

    fn matches(&self, clip: &ClipSummary) -> bool {
        match self {
            GameFilter::All => true,
            GameFilter::NoGame => clip_game(clip).is_none(),
            GameFilter::Game(name) => clip_game(clip).is_some_and(|game| {
                game.eq_ignore_ascii_case(name) || game.to_lowercase() == name.to_lowercase()
            }),
        }
    }
}

/// One card in the library grid: a real recording or a standalone editor draft.
#[derive(Clone, Copy)]
pub enum LibraryEntry<'a> {
    Clip(&'a ClipSummary),
    Draft { draft: &'a EditorDraft, source: &'a ClipSummary },
}

impl<'a> LibraryEntry<'a> {
    fn created_at_unix(self) -> u64 {
        match self {
            Self::Clip(clip) => clip.created_at_unix,
            Self::Draft { draft, .. } => draft.created_at_unix,
        }
    }

    fn size_bytes(self) -> Option<u64> {
        match self {
            Self::Clip(clip) => clip.size_bytes,
            Self::Draft { .. } => None,
        }
    }

    fn title(self) -> String {
        match self {
            Self::Clip(clip) => clip_title(clip),
            Self::Draft { draft, .. } => draft_title(draft),
        }
    }

    fn game(self) -> Option<&'a str> {
        match self {
            Self::Clip(clip) => clip_game(clip),
            Self::Draft { source, .. } => clip_game(source),
        }
    }

    pub fn is_draft(&self) -> bool {
        matches!(*self, Self::Draft { .. })
    }
}

/// The heading used for clips whose library summary has no game.
pub const NO_GAME_LABEL: &str = "No game";

/// How often the Audio page re-asks for capabilities as a safety net while the bridge watches
/// audio-server events. Events are the normal path and arrive in a few hundred milliseconds.
pub const CAPABILITIES_REFRESH_INTERVAL: Duration = Duration::from_secs(3);

/// The slow fallback used when no audio-event watcher is available (for example `pactl` is not
/// installed): still catches apps that started playing, without polling every few seconds.
pub const CAPABILITIES_FALLBACK_INTERVAL: Duration = Duration::from_secs(10);

/// How often the Settings → Audio microphone test asks the controller for a live level.
pub const MIC_LEVEL_INTERVAL: Duration = Duration::from_millis(175);

/// The workspace shown in the main pane.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum View {
    #[default]
    Library,
    Viewer,
    Editor,
    Settings,
}

impl View {
    pub fn label(self) -> &'static str {
        match self {
            View::Library => "Library",
            View::Viewer => "Viewer",
            View::Editor => "Editor",
            View::Settings => "Settings",
        }
    }
}

/// One page of the introduction shown the first time the window opens.
///
/// The whole flow lives in the interface: it changes the shared recording settings through the
/// same acknowledged controller commands as Settings, and its completion is a small local
/// record, not part of the capture contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnboardingStep {
    Welcome,
    Setup,
    Try,
    Done,
}

impl OnboardingStep {
    /// Every step, in order.
    pub const ALL: [Self; 4] =
        [OnboardingStep::Welcome, OnboardingStep::Setup, OnboardingStep::Try, OnboardingStep::Done];

    /// The short name used by the step indicator.
    pub fn label(self) -> &'static str {
        match self {
            OnboardingStep::Welcome => "Welcome",
            OnboardingStep::Setup => "Setup",
            OnboardingStep::Try => "Try",
            OnboardingStep::Done => "Done",
        }
    }

    /// The heading of this step's card.
    pub fn title(self) -> &'static str {
        match self {
            OnboardingStep::Welcome => "Welcome to Laqtah",
            OnboardingStep::Setup => "Choose what to record",
            OnboardingStep::Try => "Practice a save",
            OnboardingStep::Done => "You're ready to clip",
        }
    }

    /// The next step; `None` after Done, when the flow returns to the library.
    pub fn next(self) -> Option<Self> {
        match self {
            OnboardingStep::Welcome => Some(OnboardingStep::Setup),
            OnboardingStep::Setup => Some(OnboardingStep::Try),
            OnboardingStep::Try => Some(OnboardingStep::Done),
            OnboardingStep::Done => None,
        }
    }

    /// The previous step, or `None` on Welcome.
    pub fn previous(self) -> Option<Self> {
        match self {
            OnboardingStep::Welcome => None,
            OnboardingStep::Setup => Some(OnboardingStep::Welcome),
            OnboardingStep::Try => Some(OnboardingStep::Setup),
            OnboardingStep::Done => Some(OnboardingStep::Try),
        }
    }

    /// Zero-based position in the indicator.
    pub fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsSection {
    #[default]
    Recording,
    Audio,
    Library,
    Desktop,
    Appearance,
    Environment,
}

/// The UI's recording-mode choice for the Audio page.
///
/// The Audio page's two layouts. "All PC audio" records every detected playback output (each
/// as its own track); "Separate sources" records any explicit combination of devices and
/// applications. Microphones always live in their own card and are never disabled by switching
/// layouts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AudioMode {
    #[default]
    AllPcAudio,
    Separate,
}

impl AudioMode {
    pub const ALL: [Self; 2] = [Self::AllPcAudio, Self::Separate];
    pub const LABELS: [&'static str; 2] = ["All PC audio", "Separate sources"];

    pub fn label(self) -> &'static str {
        Self::LABELS[self.index()]
    }

    pub fn index(self) -> usize {
        match self {
            Self::AllPcAudio => 0,
            Self::Separate => 1,
        }
    }
}

fn is_microphone(kind: AudioSourceKind) -> bool {
    matches!(kind, AudioSourceKind::DefaultInput | AudioSourceKind::Input)
}

/// A source that represents system playback rather than a microphone or one application.
fn is_playback_source(kind: AudioSourceKind) -> bool {
    matches!(
        kind,
        AudioSourceKind::DefaultOutput | AudioSourceKind::OutputMonitor | AudioSourceKind::Output
    )
}

/// The playback devices "All PC audio" records.
///
/// Explicit playback endpoints/monitors cover every detected output (including the device that
/// is currently the system default), so the dynamic `DefaultOutput` pseudo-source is only the
/// fallback when a backend reports no explicit devices. Selecting both would record the
/// default device twice.
fn all_pc_playback_ids(capabilities: &Capabilities) -> Vec<&str> {
    let explicit: Vec<&str> = capabilities
        .audio_sources
        .iter()
        .filter(|source| {
            matches!(source.kind, AudioSourceKind::OutputMonitor | AudioSourceKind::Output)
        })
        .map(|source| source.id.as_str())
        .collect();
    if !explicit.is_empty() {
        return explicit;
    }
    capabilities
        .audio_sources
        .iter()
        .filter(|source| source.kind == AudioSourceKind::DefaultOutput)
        .map(|source| source.id.as_str())
        .collect()
}

/// How the controller connection is doing.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum Connection {
    #[default]
    Connecting,
    Ready,
    Offline,
}

/// A command that is in flight, so the controls can show that work has started.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pending {
    Start,
    Stop,
    Save,
}

/// One additional clip key that has not been bound yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutDraft {
    pub seconds: u32,
}

/// The row a press-to-record chord is being captured for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShortcutCapture {
    /// `None` targets the primary full-buffer key.
    pub seconds: Option<u32>,
    /// The trigger this capture replaces, when it edits an existing row.
    pub replace: Option<String>,
    /// The draft row that should disappear once the chord is sent.
    pub draft: Option<usize>,
}

/// A short-lived confirmation or error toast above the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToastNotice {
    pub message: String,
    pub error: bool,
}

/// A short status line above the main content.
#[derive(Clone, Debug, Default)]
pub struct Notice {
    pub message: String,
    pub error: bool,
    /// Optional in-app follow-up actions, for example showing a freshly saved clip.
    pub actions: Vec<NoticeAction>,
}

impl Notice {
    pub fn info(message: impl Into<String>) -> Self {
        Self { message: message.into(), error: false, actions: Vec::new() }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self { message: message.into(), error: true, actions: Vec::new() }
    }

    /// The specific confirmation for a saved replay: title, duration and the two useful next
    /// steps. The notice itself stays until another action replaces it, so it is readable.
    pub fn saved(clip_id: String, title: String, duration_seconds: f64, path: &str) -> Self {
        let mut actions = vec![NoticeAction::ShowClip(clip_id)];
        if let Some(folder) = Path::new(path).parent().filter(|folder| folder.is_absolute()) {
            actions.push(NoticeAction::OpenFolder(folder.to_path_buf()));
        }
        Self {
            message: format!("Saved \"{title}\" · {}", duration_label(duration_seconds)),
            error: false,
            actions,
        }
    }

    /// A soft-deleted clip with the undo action that restores it from the trash.
    pub fn deleted_clip(clip_id: String) -> Self {
        Self {
            message: "Clip deleted".into(),
            error: false,
            actions: vec![NoticeAction::RestoreClip(clip_id)],
        }
    }

    /// A trashed draft together with the snapshot needed to restore it.
    pub fn deleted_draft(draft: EditorDraft) -> Self {
        Self {
            message: "Draft deleted".into(),
            error: false,
            actions: vec![NoticeAction::RestoreDraft(draft)],
        }
    }
}

/// A follow-up action offered by a notice.
#[derive(Clone, Debug)]
pub enum NoticeAction {
    ShowClip(String),
    OpenFolder(std::path::PathBuf),
    RestoreClip(String),
    RestoreDraft(EditorDraft),
}

/// Where the current library lives and how much room it has.
#[derive(Clone, Debug)]
pub struct LibraryInfo {
    pub root: String,
    pub used_bytes: Option<u64>,
    pub free_bytes: Option<u64>,
    pub limit_bytes: Option<u64>,
    pub trash_retention_days: u32,
}

/// Where the window should open on launch.
#[derive(Clone, Debug, Default)]
pub struct Startup {
    pub page: Option<View>,
    pub open_clip: Option<String>,
}

impl Startup {
    pub fn destination(&self) -> Target {
        if let Some(id) = &self.open_clip {
            return Target::Clip(id.clone());
        }
        match self.page {
            Some(View::Library) => Target::Clips,
            Some(View::Settings) => Target::Settings,
            _ => Target::Window,
        }
    }
}

/// The one card currently showing a muted hover preview.
///
/// The decoded frames stay in [`HoverCache`] so hovering the same card again is free. This
/// value only tracks which frames are on screen and which sampled frame is due.
struct ActiveHover {
    clip_id: String,
    frames: Arc<HoverFrames>,
    pixels: Vec<Pixels>,
    generation: u64,
    started: Instant,
    shown: usize,
}

impl ActiveHover {
    fn new(clip_id: String, frames: Arc<HoverFrames>) -> Self {
        Self {
            clip_id,
            frames,
            pixels: Vec::new(),
            generation: u64::MAX,
            started: Instant::now(),
            shown: 0,
        }
    }

    /// Copies newly decoded frames into the shared picture type the view draws.
    fn sync(&mut self) -> bool {
        let generation = self.frames.generation();
        if generation == self.generation {
            return false;
        }
        self.generation = generation;
        let mut changed = false;
        while self.pixels.len() < self.frames.len() {
            let Some(frame) = self.frames.frame(self.pixels.len()) else { break };
            let pixels = Pixels::new();
            pixels.set(frame.width, frame.height, frame.rgba);
            self.pixels.push(pixels);
            changed = true;
        }
        changed
    }

    fn tick(&mut self, now: Instant) -> bool {
        let mut changed = self.sync();
        if self.pixels.is_empty() {
            return changed;
        }
        let frame = (now.saturating_duration_since(self.started).as_millis()
            / HOVER_FRAME_INTERVAL.as_millis()) as usize
            % self.pixels.len();
        if frame != self.shown {
            self.shown = frame;
            changed = true;
        }
        changed
    }

    fn pixels(&self) -> Option<&Pixels> {
        self.pixels.get(self.shown).filter(|pixels| pixels.size().0 > 0)
    }
}

/// Everything the view reads.
pub struct State {
    pub view: View,
    /// The first-run introduction shown instead of the library, or `None` once it is done.
    pub onboarding: Option<OnboardingStep>,
    pub connection: Connection,
    pub connection_error: Option<String>,
    pub capture: Option<CaptureState>,
    pub capabilities: Option<Capabilities>,
    pub defaults: Option<RecordingDefaults>,
    pub defaults_error: Option<String>,
    pub settings_section: SettingsSection,
    pub settings_search: rune::TextEdit,
    pub settings_menu: Option<String>,
    /// The window's persisted look: appearance, theme, palette and motion.
    pub appearance: AppearancePreferences,
    /// Whether appearance changes should be written to `config.toml` (the real window) or
    /// kept in memory (tests and scripted headless renders).
    pub(crate) persist_appearance: bool,
    /// Whether editor panel size changes should be written to `config.toml`.
    pub(crate) persist_editor_layout: bool,
    pub recording_menu_open: bool,
    pub quality_menu_open: bool,
    pub replay_menu_open: bool,
    pub replay_shortcut_modifiers: Option<rune::Mods>,
    replay_shortcut_key: Option<rune::PhysicalKeyCode>,
    pub replay_shortcut_error: Option<String>,
    /// Which row the next recorded chord belongs to.
    shortcut_capture: ShortcutCapture,
    /// New clip-key rows that have not been bound yet.
    pub shortcut_drafts: Vec<ShortcutDraft>,
    pub last_screen_target: Option<String>,
    pub audio_sources_expanded: bool,
    pub audio_mode: AudioMode,
    /// Application labels discovered during this window session, so the Audio page can remind
    /// the user which inactive apps will reappear once they play audio again.
    pub remembered_audio_apps: Vec<String>,
    /// Whether the mode was derived from the loaded selection or chosen by the user. Once set,
    /// capability refreshes never replace the user's mode.
    audio_mode_initialized: bool,
    /// Whether the bridge is watching audio-server events, so the Audio page gets pushed
    /// refreshes instead of relying on the slow fallback poll.
    pub audio_watch_active: bool,
    /// The live microphone test level, 0–100.
    pub mic_level: u8,
    /// Why the microphone test cannot start, when it cannot.
    pub mic_level_reason: Option<String>,
    /// When the last microphone poll was sent, so a tick cannot queue another one.
    pub(crate) mic_level_polled_at: Option<Instant>,
    /// The id the current poll belongs to.
    mic_level_id: Option<String>,
    /// The in-flight poll's token. Replies with another token are stale.
    mic_level_request: Option<u64>,
    /// Bumped whenever the test starts, stops or changes device.
    mic_level_token: u64,
    /// When capabilities were last requested or received. Shared by the entry refresh, the manual
    /// button and the fallback poll so they cannot stack up.
    pub(crate) last_capabilities_refresh: Option<Instant>,
    pub settings_saving: bool,
    pub settings_saved_until: Option<f64>,
    /// The transient toast above the window, such as "Clip updated".
    pub toast: Option<ToastNotice>,
    pub toast_until: Option<f64>,
    pub desktop: Option<DesktopStatus>,
    /// The notify-only updater state, read from the controller when Settings → Environment opens.
    pub update_status: Option<UpdateStatus>,
    pub update_checking: bool,
    /// Whether the bundled What's New notes are expanded.
    pub update_notes_open: bool,
    pub library: Option<LibraryInfo>,
    pub clips: Vec<ClipSummary>,
    /// Standalone editor drafts, stored outside the recordings and listed as their own cards.
    pub drafts: Vec<EditorDraft>,
    pub clips_loaded: bool,
    pub pending: Option<Pending>,
    pub notice: Option<Notice>,
    pub selected_clip: Option<String>,
    pub library_search: rune::TextEdit,
    /// Session-only library ordering and filters. They reset when the window closes.
    pub library_sort: LibrarySort,
    pub library_game_filter: GameFilter,
    pub library_favorites: bool,
    /// Which library header select is open, if any.
    pub library_menu: Option<String>,
    /// The draft whose delete confirmation is open on its library card.
    pub draft_delete_confirm: Option<String>,
    /// The card whose muted hover preview is on screen, after the hover delay.
    pub hover_clip: Option<String>,
    active_hover: Option<ActiveHover>,
    /// The scroll offset when this hover started; a scroll stops the preview.
    hover_scroll: f32,
    hover_cache: HoverCache,
    /// The clip the editor opened, with its tracks and waveform peaks.
    pub prepared: Option<PreparedClip>,
    /// The decoded frames of the opened clip.
    pub preview: Option<Preview>,
    /// The edits of the opened clip: trim, spans, overlays and saved viewer track mutes.
    pub edits: Option<EditModel>,
    /// The standalone draft currently open in the editor, when one is being edited.
    pub active_draft_id: Option<String>,
    /// A draft loaded from disk while its source recording is being prepared.
    pending_draft_edits: Option<EditorDraft>,
    /// Initial edits copied from the viewer or a clip when creating a new draft.
    new_draft_base: Option<EditModel>,
    /// True while the editor is waiting for a source recording so it can create its draft.
    creating_new_draft: bool,
    pub history: edit_helpers::History,
    /// Edit model before the current continuous gesture (slider drag or typing session), so
    /// preview updates stay live while undo history and disk see one commit on release/blur.
    pub(crate) live_edit_origin: Option<EditModel>,
    pub preview_muted: bool,
    /// Timeline editor state for the open clip.
    pub editor: crate::editor::EditorState,
    /// Decoded image overlays for the editor preview, keyed by graphic id.
    pub graphic_pixels: HashMap<String, Pixels>,
    /// Image path requested for each graphic id, so a replacement decodes again and stale
    /// background results are discarded.
    pub(crate) graphic_source_paths: HashMap<String, String>,
    pub(crate) graphic_pixels_tx: std::sync::mpsc::Sender<(String, String, Pixels)>,
    pub(crate) graphic_pixels_rx: std::sync::mpsc::Receiver<(String, String, Pixels)>,
    /// Whether an export is running.
    pub exporting: bool,
    /// Progress (0..=1) of the running editor export, when known.
    pub export_progress: Option<f64>,
    /// Why the last editor export failed, shown inline in the export dialog.
    pub export_error: Option<String>,
    pub(crate) persist_edits: bool,
    /// The stills the library shows, by clip id.
    pub thumbnails: HashMap<String, Image>,
    /// The clips whose still was asked for, so the controller is not asked twice.
    pub asked: HashSet<String>,
    /// The image cache that decodes the stills.
    pub images: Option<ImageCache>,
    pub viewer_details: bool,
    pub viewer_fullscreen: bool,
    /// Whether the viewer's audio-track dropdown is open above the timeline.
    pub viewer_audio_menu: bool,
    /// Whether the viewer timeline draws an audio waveform over the filmstrip.
    pub viewer_show_waveform: bool,
    /// Specific track stream whose waveform is pinned in the viewer, or `None` for the first
    /// audible track.
    pub viewer_waveform_track: Option<u32>,
    /// Which trim edge is being dragged right now: `true` for the in point, `false` for out.
    pub viewer_trim_edge: Option<bool>,
    pub viewer_delete_confirm: bool,
    pub viewer_scrub: Option<f64>,
    /// Whether the viewer's transport overlay is showing. While playing it auto-hides after
    /// pointer activity settles, and any pointer movement brings it back.
    pub viewer_controls_shown: bool,
    viewer_controls_deadline: Option<f64>,
    /// Rune's native video/audio player for the open clip. The editor keeps the custom
    /// preview because it needs per-track mixing.
    pub viewer_media: Option<rune::Player>,
    viewer_media_state: Option<rune::PlayerState>,
    /// The viewer's playback tracks prepared with waveform peaks.
    pub viewer_prepared: Option<PreparedClip>,
    /// The mixer that plays the viewer's independent tracks while Rune's video plays muted.
    viewer_audio: Option<ViewerAudio>,
    /// Whether the mixer accepted playback and the native player's audio is muted.
    viewer_audio_active: bool,
    /// Whether the viewer mixer is currently playing.
    viewer_audio_playing: bool,
    /// Why per-track viewer playback fell back to the native player's default audio.
    pub viewer_audio_error: Option<String>,
    /// Whether the viewer asked the controller to prepare the clip's playback tracks.
    viewer_playback_requested: bool,
    /// The last edit model persisted for the viewer clip, used to save track mutes
    /// without committing uncommitted trim handles.
    viewer_saved_edits: Option<EditModel>,
    /// The viewer's Rune timeline model: frame math, playhead, clip trim and drag transactions.
    pub(crate) viewer_timeline: ViewerTimeline,
    /// The viewer filmstrip, decoded in memory for this open viewer only.
    pub viewer_strip: Option<Filmstrip>,
    viewer_strip_generation: u64,
    /// The editor filmstrip for the clip open in the timeline editor.
    pub editor_strip: Option<Filmstrip>,
    editor_strip_generation: u64,
    /// Rune's setup waker, handed to each viewer player so end-of-stream wakes the loop.
    pub viewer_waker: Option<rune::Waker>,
    pub viewer_volume: u8,
    /// Whether the viewer's trim handles differ from the saved edits.
    pub viewer_trim_dirty: bool,
    /// Whether the viewer's Save trimmed clip choice dialog is open.
    pub viewer_save_dialog: bool,
    /// Progress (0..=1) while the viewer creates a new trimmed clip, when one is running.
    pub viewer_copy_progress: Option<f64>,
    /// Progress (0..=1) while the viewer rewrites this clip's video, when running.
    pub viewer_update_progress: Option<f64>,
    pub library_scroll: Rc<Cell<f32>>,
    /// The frame count the view last drew, so a new frame asks for a new frame.
    pub(crate) preview_generation: u64,
    /// The window's content size, as the last layout measured it (the app resizes itself on
    /// Linux's borderless window).
    pub window: (f32, f32),
    /// The size the window had when the current resize drag began.
    pub resize_base: Option<(f32, f32)>,
    /// The Rune app handle, so the window can register the global save key.
    #[allow(dead_code)]
    handle: Option<rune::AppHandle<State>>,
    /// The save keys this window registered with Rune's shortcut service.
    #[allow(dead_code)]
    shortcut_ids: Vec<rune::ShortcutId>,
    /// The accelerators the registrations above tried.
    #[allow(dead_code)]
    shortcut_bindings: Vec<SaveShortcut>,
    open_on_load: bool,
    pub(crate) actions: Option<Sender<Action>>,
}

impl Default for State {
    fn default() -> Self {
        let (graphic_pixels_tx, graphic_pixels_rx) = std::sync::mpsc::channel();
        Self {
            view: View::Library,
            onboarding: None,
            connection: Connection::Connecting,
            connection_error: None,
            capture: None,
            capabilities: None,
            defaults: None,
            defaults_error: None,
            settings_section: SettingsSection::default(),
            settings_search: rune::TextEdit::new(""),
            settings_menu: None,
            appearance: AppearancePreferences::default(),
            persist_appearance: false,
            persist_editor_layout: false,
            recording_menu_open: false,
            quality_menu_open: false,
            replay_menu_open: false,
            replay_shortcut_modifiers: None,
            replay_shortcut_key: None,
            replay_shortcut_error: None,
            shortcut_capture: ShortcutCapture::default(),
            shortcut_drafts: Vec::new(),
            last_screen_target: None,
            audio_sources_expanded: false,
            audio_mode: AudioMode::AllPcAudio,
            remembered_audio_apps: Vec::new(),
            audio_mode_initialized: false,
            audio_watch_active: false,
            mic_level: 0,
            mic_level_reason: None,
            mic_level_polled_at: None,
            mic_level_id: None,
            mic_level_request: None,
            mic_level_token: 0,
            last_capabilities_refresh: None,
            settings_saving: false,
            settings_saved_until: None,
            toast: None,
            toast_until: None,
            desktop: None,
            update_status: None,
            update_checking: false,
            update_notes_open: false,
            library: None,
            clips: Vec::new(),
            drafts: Vec::new(),
            clips_loaded: false,
            pending: None,
            notice: None,
            selected_clip: None,
            library_search: rune::TextEdit::new(""),
            library_sort: LibrarySort::default(),
            library_game_filter: GameFilter::default(),
            library_favorites: false,
            library_menu: None,
            draft_delete_confirm: None,
            hover_clip: None,
            active_hover: None,
            hover_scroll: 0.0,
            hover_cache: HoverCache::default(),
            prepared: None,
            preview: None,
            preview_generation: 0,
            window: (0.0, 0.0),
            resize_base: None,
            handle: None,
            shortcut_ids: Vec::new(),
            shortcut_bindings: Vec::new(),
            edits: None,
            active_draft_id: None,
            pending_draft_edits: None,
            new_draft_base: None,
            creating_new_draft: false,
            history: edit_helpers::History::default(),
            live_edit_origin: None,
            preview_muted: false,
            editor: crate::editor::EditorState::default(),
            graphic_pixels: HashMap::new(),
            graphic_source_paths: HashMap::new(),
            graphic_pixels_tx,
            graphic_pixels_rx,
            exporting: false,
            export_progress: None,
            export_error: None,
            persist_edits: false,
            thumbnails: HashMap::new(),
            asked: HashSet::new(),
            images: None,
            viewer_details: false,
            viewer_fullscreen: false,
            viewer_audio_menu: false,
            viewer_show_waveform: false,
            viewer_waveform_track: None,
            viewer_trim_edge: None,
            viewer_delete_confirm: false,
            viewer_scrub: None,
            viewer_controls_shown: true,
            viewer_controls_deadline: None,
            viewer_media: None,
            viewer_media_state: None,
            viewer_prepared: None,
            viewer_audio: None,
            viewer_audio_active: false,
            viewer_audio_playing: false,
            viewer_audio_error: None,
            viewer_playback_requested: false,
            viewer_saved_edits: None,
            viewer_timeline: ViewerTimeline::default(),
            viewer_strip: None,
            editor_strip: None,
            editor_strip_generation: 0,
            viewer_save_dialog: false,
            viewer_copy_progress: None,
            viewer_update_progress: None,
            viewer_strip_generation: 0,
            viewer_waker: None,
            viewer_volume: 100,
            viewer_trim_dirty: false,
            library_scroll: Rc::default(),
            open_on_load: false,
            actions: None,
        }
    }
}

impl State {
    pub fn new(bridge: Bridge, startup: Startup, handle: Option<rune::AppHandle<State>>) -> Self {
        let mut state = Self { actions: Some(bridge.actions()), handle, ..Self::default() };
        if let Some(page) = startup.page {
            state.view = page;
        }
        state.open_on_load = startup.open_clip.is_some();
        state.selected_clip = startup.open_clip;
        if state.selected_clip.is_some() {
            state.view = View::Library;
        }
        state
    }

    /// Opens the introduction at its first step. The window calls this when the config
    /// directory has no completion record; Settings uses it for Run setup again.
    pub fn begin_onboarding(&mut self) {
        self.onboarding = Some(OnboardingStep::Welcome);
        self.view = View::Library;
        self.close_recording_menu();
        self.close_quality_menu();
        self.close_replay_menu();
        self.settings_menu = None;
        self.notice = None;
    }

    /// Moves to the next step. Done finishes the introduction and lands on the library.
    pub fn advance_onboarding(&mut self) {
        let Some(step) = self.onboarding else { return };
        if let Some(next) = step.next() {
            self.onboarding = Some(next);
        } else {
            self.finish_onboarding_with(false, |skipped| {
                OnboardingRecord::default().finish(skipped)
            });
        }
    }

    /// Moves back one step. Welcome stays put.
    pub fn back_onboarding(&mut self) {
        if let Some(previous) = self.onboarding.and_then(OnboardingStep::previous) {
            self.onboarding = Some(previous);
        }
    }

    /// Leaves the introduction at any point. The choice is persisted like finishing it.
    pub fn skip_onboarding(&mut self) {
        self.finish_onboarding_with(true, |skipped| OnboardingRecord::default().finish(skipped));
    }

    /// Reopens the introduction from Settings. The previous completion stays on disk until this
    /// run reaches Done or Skip, so closing the window mid-way keeps it closed next launch.
    pub fn run_setup_again(&mut self) {
        self.begin_onboarding();
    }

    /// The Try step saves a real replay through the same command as the Save button. It is only
    /// shown while the buffer has something to save.
    pub fn onboarding_test_save(&mut self) {
        if self.onboarding == Some(OnboardingStep::Try) {
            self.save();
        }
    }

    /// Whether Try can offer a save: the replay is filling and holds at least a moment of
    /// history. A session recording has no replay buffer to save.
    pub fn onboarding_buffer_ready(&self) -> bool {
        self.available_seconds() > 0
            && matches!(self.status(), CaptureStatus::Filling | CaptureStatus::Ready)
    }

    /// Hides the introduction and persists how it ended. `persist` is injectable so tests can
    /// keep the config directory untouched; it receives the Skip choice.
    pub(crate) fn finish_onboarding_with(
        &mut self,
        skipped: bool,
        persist: impl FnOnce(bool) -> anyhow::Result<()>,
    ) {
        self.onboarding = None;
        self.close_recording_menu();
        self.close_quality_menu();
        self.close_replay_menu();
        self.settings_menu = None;
        self.view = View::Library;
        self.send(Action::Refresh, self.pending);
        self.request_thumbnails();
        if let Err(error) = persist(skipped) {
            self.notice = Some(Notice::error(format!(
                "Setup closed, but the completion record could not be saved: {error}"
            )));
        }
    }

    pub(crate) fn send(&mut self, action: Action, pending: Option<Pending>) -> bool {
        if self.actions.as_ref().is_some_and(|actions| actions.send(action).is_ok()) {
            self.pending = pending;
            self.notice = None;
            true
        } else {
            false
        }
    }

    pub fn start(&mut self) {
        if self.can_start() {
            // Capture always wins over a card preview: stop it and drop cached frames first.
            self.stop_hover_for_capture();
            let action = if self
                .defaults
                .as_ref()
                .is_some_and(|defaults| defaults.capture.target_id == "portal")
            {
                Action::StartWithPicker
            } else {
                Action::Start
            };
            self.send(action, Some(Pending::Start));
        }
    }

    pub fn stop(&mut self) {
        if self.can_stop() {
            self.send(Action::Stop, Some(Pending::Stop));
        }
    }

    pub fn save(&mut self) {
        self.save_with_seconds(self.save_length_seconds().and_then(|s| u32::try_from(s).ok()));
    }

    /// Saves through the same guard as the Save button. A shortcut callback uses this so a
    /// shake or a key press while nothing is recording stays a quiet no-op.
    pub fn save_with_seconds(&mut self, seconds: Option<u32>) {
        if self.can_save() {
            self.send(Action::Save(seconds.map(u64::from)), Some(Pending::Save));
        }
    }

    /// The persisted default clip length. `None` saves the full available replay.
    pub fn save_length_seconds(&self) -> Option<u64> {
        self.defaults.as_ref().and_then(|defaults| defaults.save_seconds).map(u64::from)
    }

    /// The primary key and every clip key, in interface order. A fresh installation with no
    /// saved list shows the suggested default primary key.
    pub fn displayed_shortcuts(&self) -> Vec<SaveShortcut> {
        if let Some(status) = &self.desktop {
            let list = status.shortcut_list();
            if !list.is_empty() || status.shortcut_disabled {
                return list;
            }
        }
        vec![SaveShortcut::new(laqtah_contract::DEFAULT_REPLAY_SHORTCUT, None)]
    }

    /// The configured clip keys, excluding the primary full-buffer key.
    pub fn extra_shortcuts(&self) -> Vec<SaveShortcut> {
        self.displayed_shortcuts().into_iter().filter(|shortcut| !shortcut.is_primary()).collect()
    }

    pub fn configure_shortcut(&mut self) {
        if self.connection == Connection::Ready {
            self.send(Action::ConfigureShortcut, self.pending);
        }
    }

    pub fn request_replay_shortcut(
        &mut self,
        shortcut: Option<&rune::Shortcut>,
    ) -> Result<(), rune::ShortcutError> {
        if self.connection != Connection::Ready || self.actions.is_none() {
            return Err(rune::ShortcutError::NotRunning);
        }
        let capture = self.shortcut_capture.clone();
        if let Some(shortcut) = shortcut {
            let trigger = portal_trigger(shortcut);
            if let Some(previous_trigger) = capture.replace.clone() {
                self.send(
                    Action::RebindShortcut {
                        previous_trigger,
                        preferred_trigger: trigger,
                        seconds: capture.seconds,
                    },
                    self.pending,
                );
            } else {
                self.send(
                    Action::BindShortcut { preferred_trigger: trigger, seconds: capture.seconds },
                    self.pending,
                );
            }
            if let Some(index) = capture.draft {
                self.remove_shortcut_draft(index);
            }
        } else if capture.seconds.is_some() {
            if let Some(trigger) = capture.replace {
                self.send(Action::RemoveShortcut(trigger), self.pending);
            } else if let Some(index) = capture.draft {
                self.remove_shortcut_draft(index);
            }
        } else {
            self.disable_shortcut();
        }
        Ok(())
    }

    pub fn toggle_replay_menu(&mut self) {
        if self.replay_menu_open {
            self.close_replay_menu();
        } else {
            self.replay_shortcut_error = None;
            self.replay_menu_open = true;
            self.settings_menu = None;
        }
    }

    /// Records the primary full-buffer key.
    pub fn begin_replay_shortcut_capture(&mut self) {
        self.begin_shortcut_capture(ShortcutCapture::default());
    }

    /// Whether the primary row is the one currently listening for a chord.
    pub fn capturing_primary_shortcut(&self) -> bool {
        self.replay_shortcut_modifiers.is_some() && self.shortcut_capture.seconds.is_none()
    }

    /// Whether this configured clip row is the one currently listening for a chord.
    pub fn capturing_extra_shortcut(&self, trigger: &str) -> bool {
        self.replay_shortcut_modifiers.is_some()
            && self.shortcut_capture.replace.as_deref() == Some(trigger)
    }

    /// Whether this new clip row is the one currently listening for a chord.
    pub fn capturing_shortcut_draft(&self, index: usize) -> bool {
        self.replay_shortcut_modifiers.is_some() && self.shortcut_capture.draft == Some(index)
    }

    /// Records the key for one existing clip row.
    pub fn begin_extra_shortcut_capture(&mut self, seconds: u32, replace: String) {
        self.begin_shortcut_capture(ShortcutCapture {
            seconds: Some(seconds),
            replace: Some(replace),
            draft: None,
        });
    }

    /// Records the key for a new clip row; the row disappears once the bind is sent.
    pub fn begin_shortcut_draft_capture(&mut self, index: usize) {
        let Some(draft) = self.shortcut_drafts.get(index) else { return };
        self.begin_shortcut_capture(ShortcutCapture {
            seconds: Some(draft.seconds),
            replace: None,
            draft: Some(index),
        });
    }

    fn begin_shortcut_capture(&mut self, capture: ShortcutCapture) {
        self.shortcut_capture = capture;
        self.replay_shortcut_modifiers = Some(rune::Mods::default());
        self.replay_shortcut_error = None;
    }

    pub fn capture_replay_shortcut(&mut self, input: &rune::PhysicalInput) -> bool {
        use rune::{PhysicalInput, PhysicalKeyCode as Key};
        if matches!(input, PhysicalInput::FocusLost) {
            self.replay_shortcut_modifiers = None;
            self.replay_shortcut_key = None;
            return false;
        }
        if let PhysicalInput::Key { key, pressed, .. } = *input
            && self.replay_shortcut_key == Some(key)
        {
            if !pressed {
                self.replay_shortcut_key = None;
            }
            return true;
        }
        let Some(held) = &mut self.replay_shortcut_modifiers else { return false };
        match *input {
            PhysicalInput::Modifiers(mods) => *held = mods,
            PhysicalInput::Key { key, mods, pressed: true, repeat: false, .. } => {
                *held = mods;
                match key {
                    Key::ShiftLeft
                    | Key::ShiftRight
                    | Key::ControlLeft
                    | Key::ControlRight
                    | Key::AltLeft
                    | Key::AltRight
                    | Key::SuperLeft
                    | Key::SuperRight => {}
                    key => {
                        self.replay_shortcut_key = Some(key);
                        let result = if key == Key::Escape {
                            self.request_replay_shortcut(None)
                        } else {
                            rune::Shortcut::from_physical_key(key, mods).and_then(|shortcut| {
                                shortcut.require_modifier()?;
                                self.request_replay_shortcut(Some(&shortcut))
                            })
                        };
                        match result {
                            Ok(()) => {
                                self.replay_shortcut_modifiers = None;
                                self.shortcut_capture = ShortcutCapture::default();
                            }
                            Err(error) => self.replay_shortcut_error = Some(error.to_string()),
                        }
                    }
                }
            }
            _ => {}
        }
        true
    }

    pub fn disable_shortcut(&mut self) {
        if self.connection == Connection::Ready {
            self.shortcut_drafts.clear();
            self.send(Action::DisableShortcut, self.pending);
        }
    }

    pub fn clear_shortcuts(&mut self) {
        if self.connection == Connection::Ready {
            self.shortcut_drafts.clear();
            self.send(Action::ClearShortcuts, self.pending);
        }
    }

    /// Turns the short save success/failure chime on or off.
    pub fn set_save_sound(&mut self, enabled: bool) {
        if self.connection != Connection::Ready || self.settings_saving {
            return;
        }
        if self.desktop.as_ref().is_some_and(|status| status.save_sound == enabled) {
            return;
        }
        self.save_setting(Action::SetSaveSound(enabled));
    }

    /// Starts the background recorder and tray at desktop login.
    pub fn set_autostart(&mut self, enabled: bool) {
        if self.connection != Connection::Ready || self.settings_saving {
            return;
        }
        if self.desktop.as_ref().is_some_and(|status| status.autostart == enabled) {
            return;
        }
        self.save_setting(Action::SetAutostart(enabled));
    }

    /// Asks the controller to check the built-in release feed. The controller refuses while a
    /// recording, save or export is running.
    pub fn check_for_updates(&mut self) {
        if self.connection != Connection::Ready
            || self.update_checking
            || self.running()
            || self.exporting
        {
            return;
        }
        if self.send(Action::CheckForUpdates, self.pending) {
            self.update_checking = true;
        }
    }

    /// Stops reporting one release version; a newer version appears again.
    pub fn skip_update(&mut self, version: String) {
        if self.connection == Connection::Ready && !self.update_checking {
            self.send(Action::SkipUpdate(version), self.pending);
        }
    }

    /// Refreshes the updater state without contacting the feed.
    pub fn refresh_update_status(&mut self) {
        if self.connection == Connection::Ready {
            self.send(Action::ReadUpdateStatus, self.pending);
        }
    }

    /// Switches release channel.
    pub fn set_update_channel(&mut self, channel: laqtah_contract::UpdateChannel) {
        if self.connection != Connection::Ready || self.settings_saving {
            return;
        }
        let Some(status) = &self.update_status else {
            return;
        };
        if status.channel == channel {
            return;
        }
        let enabled = status.enabled;
        self.save_setting(Action::SetUpdateSettings { enabled, channel });
    }

    /// Turns automatic update checks on or off.
    pub fn set_update_enabled(&mut self, enabled: bool) {
        if self.connection != Connection::Ready || self.settings_saving {
            return;
        }
        let Some(status) = &self.update_status else {
            return;
        };
        if status.enabled == enabled {
            return;
        }
        let channel = status.channel;
        self.save_setting(Action::SetUpdateSettings { enabled, channel });
    }

    /// Shows or hides the notes bundled with this build.
    pub fn toggle_update_notes(&mut self) {
        self.update_notes_open = !self.update_notes_open;
    }

    /// Adds an unbound clip-key row. Its key is recorded before anything is sent to the
    /// controller, so a cancelled capture leaves no half-configured binding behind.
    pub fn add_shortcut_draft(&mut self) {
        if self.displayed_shortcuts().len() >= laqtah_contract::MAX_SAVE_SHORTCUTS {
            self.replay_shortcut_error = Some(format!(
                "Laqtah supports at most {} save keys; remove one first.",
                laqtah_contract::MAX_SAVE_SHORTCUTS
            ));
            return;
        }
        self.replay_shortcut_error = None;
        self.shortcut_drafts.push(ShortcutDraft { seconds: 30 });
    }

    pub fn remove_shortcut_draft(&mut self, index: usize) {
        if index < self.shortcut_drafts.len() {
            self.shortcut_drafts.remove(index);
        }
    }

    pub fn set_shortcut_draft_seconds(&mut self, index: usize, seconds: u32) {
        if let Some(draft) = self.shortcut_drafts.get_mut(index) {
            draft.seconds = seconds;
        }
    }

    /// Removes one configured clip key.
    pub fn remove_extra_shortcut(&mut self, trigger: &str) {
        if self.connection == Connection::Ready {
            self.send(Action::RemoveShortcut(trigger.to_owned()), self.pending);
        }
    }

    /// Changes the clip length of an already bound key.
    pub fn set_extra_shortcut_seconds(&mut self, trigger: &str, seconds: u32) {
        if self.connection != Connection::Ready {
            return;
        }
        self.send(
            Action::BindShortcut { preferred_trigger: trigger.to_owned(), seconds: Some(seconds) },
            self.pending,
        );
    }

    pub fn toggle_recording_menu(&mut self) {
        self.recording_menu_open = !self.recording_menu_open;
        self.settings_menu = None;
    }

    pub fn close_recording_menu(&mut self) {
        self.recording_menu_open = false;
        self.settings_menu = None;
    }

    pub fn close_quality_menu(&mut self) {
        self.quality_menu_open = false;
        self.settings_menu = None;
    }

    pub fn close_replay_menu(&mut self) {
        self.replay_shortcut_modifiers = None;
        self.replay_shortcut_key = None;
        self.replay_menu_open = false;
        self.settings_menu = None;
    }

    pub fn change_recording(&mut self, change: RecordingChange) {
        let permitted = match change {
            RecordingChange::AutoRecord(_)
            | RecordingChange::AudioVolume { .. }
            | RecordingChange::SaveSeconds(_) => {
                self.connection == Connection::Ready && !self.settings_saving
            }
            RecordingChange::CaptureMode(mode) => {
                self.can_change_capture()
                    && self.defaults.as_ref().is_none_or(|defaults| defaults.capture.mode != mode)
                    && (!mode.is_session()
                        || self
                            .capabilities
                            .as_ref()
                            .is_some_and(|capabilities| capabilities.supports_session_recording))
            }
            _ => self.can_change_capture(),
        };
        if permitted {
            self.save_setting(Action::ChangeRecording(change));
        }
    }

    /// Sends a group of capture changes that belong to one user action (a preset, or a mode
    /// switch that rewrites several source rows). The permission is checked once, before the
    /// first change sets `settings_saving`; each change still travels through the same
    /// acknowledged settings transaction as a single edit.
    fn change_recording_many(&mut self, changes: Vec<RecordingChange>) {
        if changes.is_empty() || self.connection != Connection::Ready || self.settings_saving {
            return;
        }
        if !self.can_change_capture() {
            return;
        }
        for change in changes {
            self.save_setting(Action::ChangeRecording(change));
        }
    }

    /// Changes the default clip length used by the Save button and the global shortcut.
    pub fn set_save_length(&mut self, seconds: Option<u32>) {
        if self.defaults.as_ref().and_then(|defaults| defaults.save_seconds) == seconds {
            return;
        }
        self.change_recording(RecordingChange::SaveSeconds(seconds));
    }

    /// Switches the Audio page layout and makes "All PC audio" include every playback output.
    ///
    /// "All PC audio" enables every detected playback device (each becomes its own track),
    /// disables selected applications and other non-microphone extras, and never touches
    /// microphones. Switching to "Separate sources" leaves the explicit selection alone so the
    /// user can add or remove any device or application in the unified source list.
    pub fn set_audio_mode(&mut self, mode: AudioMode) {
        self.audio_mode_initialized = true;
        if self.audio_mode == mode || !self.can_change_capture() {
            return;
        }
        self.audio_mode = mode;
        if mode == AudioMode::AllPcAudio {
            self.sync_all_pc_audio();
        }
    }

    /// Reconciles the selected sources with "All PC audio": every detected playback device is
    /// enabled, selected applications and the redundant default alias are left out, and
    /// microphones keep whatever the user set.
    fn sync_all_pc_audio(&mut self) {
        if !self.audio_mode_initialized || self.audio_mode != AudioMode::AllPcAudio {
            return;
        }
        let (Some(defaults), Some(capabilities)) = (&self.defaults, &self.capabilities) else {
            return;
        };
        let playback_ids: HashSet<&str> = all_pc_playback_ids(capabilities).into_iter().collect();
        if playback_ids.is_empty() {
            return;
        }
        let mut changes = Vec::new();
        for id in &defaults.capture.audio_source_ids {
            let Some(source) = capabilities.audio_sources.iter().find(|source| source.id == *id)
            else {
                continue;
            };
            if is_microphone(source.kind) || playback_ids.contains(id.as_str()) {
                continue;
            }
            changes.push(RecordingChange::AudioSource { id: id.clone(), enabled: false });
        }
        for source in capabilities
            .audio_sources
            .iter()
            .filter(|source| playback_ids.contains(source.id.as_str()))
            .filter(|source| !defaults.capture.audio_source_ids.contains(&source.id))
        {
            changes.push(RecordingChange::AudioSource { id: source.id.clone(), enabled: true });
        }
        self.change_recording_many(changes);
    }

    /// Derives the starting layout from the saved explicit source selection. Runs once, when both
    /// the defaults and the capabilities are first available. Later capability refreshes keep
    /// the chosen layout and, in All PC audio mode, add newly connected playback devices.
    fn initialize_audio_mode(&mut self) {
        if self.audio_mode_initialized {
            return;
        }
        let (Some(defaults), Some(capabilities)) = (&self.defaults, &self.capabilities) else {
            return;
        };
        let selected = &defaults.capture.audio_source_ids;
        let desired = all_pc_playback_ids(capabilities);
        let selected_sources: Vec<&laqtah_contract::AudioSource> = selected
            .iter()
            .filter_map(|id| capabilities.audio_sources.iter().find(|source| source.id == *id))
            .collect();
        let has_non_playback = selected_sources
            .iter()
            .any(|source| !is_microphone(source.kind) && !is_playback_source(source.kind));
        let selected_playback: Vec<&laqtah_contract::AudioSource> = selected_sources
            .iter()
            .copied()
            .filter(|source| is_playback_source(source.kind))
            .collect();
        let selected_explicit =
            selected_playback.iter().any(|source| source.kind != AudioSourceKind::DefaultOutput);
        let selected_default_alias =
            selected_playback.iter().any(|source| source.kind == AudioSourceKind::DefaultOutput);
        let all_desired_selected = !desired.is_empty()
            && desired.iter().all(|want| selected.iter().any(|have| have.as_str() == *want));
        // A legacy All PC audio selection stored only the default output; treat it as the
        // simple layout and let the sync below replace it with every explicit playback device.
        let separate = has_non_playback
            || (selected_explicit && (selected_default_alias || !all_desired_selected));
        self.audio_mode = if separate { AudioMode::Separate } else { AudioMode::AllPcAudio };
        self.audio_mode_initialized = true;
        if !separate {
            self.sync_all_pc_audio();
        }
    }

    /// Toggles one source without changing the Audio page layout.
    ///
    /// Microphone changes are independent of the layout and use their own controls.
    pub fn toggle_audio_source(&mut self, id: String, enabled: bool, _kind: AudioSourceKind) {
        if !self.can_change_capture() {
            return;
        }
        self.change_recording(RecordingChange::AudioSource { id, enabled });
    }

    /// Enables exactly one microphone source and disables every other microphone source.
    ///
    /// This is the device-selector path: the controller records explicit source ids, so choosing
    /// a device means sending one enable change for the chosen id and disable changes for the
    /// other microphone ids. Microphones are independent of `audio_mode`.
    pub fn select_microphone(&mut self, selected: String) {
        if !self.can_change_capture() {
            return;
        }
        let microphones = self.microphone_ids();
        if !microphones.iter().any(|id| id == &selected) {
            return;
        }
        let current = self
            .defaults
            .as_ref()
            .map(|defaults| defaults.capture.audio_source_ids.clone())
            .unwrap_or_default();
        let changes = microphones
            .iter()
            .map(|id| (id.clone(), id == &selected))
            .filter(|(id, enabled)| current.contains(id) != *enabled)
            .collect::<Vec<_>>();
        for (id, enabled) in changes {
            self.save_setting(Action::ChangeRecording(RecordingChange::AudioSource {
                id,
                enabled,
            }));
        }
    }

    /// Turns the microphone on or off without changing the recording mode.
    ///
    /// Enabling picks the current microphone, else the default input, else the first reported
    /// input. Disabling clears every selected microphone source.
    pub fn set_microphone_enabled(&mut self, enabled: bool) {
        if !self.can_change_capture() {
            return;
        }
        let microphones = self.microphone_ids();
        if microphones.is_empty() {
            return;
        }
        let selected = self
            .defaults
            .as_ref()
            .map(|defaults| defaults.capture.audio_source_ids.clone())
            .unwrap_or_default();
        if enabled {
            let target = microphones
                .iter()
                .find(|id| selected.contains(id))
                .cloned()
                .or_else(|| {
                    self.capabilities.as_ref().and_then(|capabilities| {
                        capabilities
                            .audio_sources
                            .iter()
                            .find(|source| source.kind == AudioSourceKind::DefaultInput)
                            .map(|source| source.id.clone())
                    })
                })
                .or_else(|| microphones.first().cloned());
            if let Some(id) = target {
                self.select_microphone(id);
            }
        } else {
            for id in microphones.iter().filter(|id| selected.contains(id)) {
                self.save_setting(Action::ChangeRecording(RecordingChange::AudioSource {
                    id: id.clone(),
                    enabled: false,
                }));
            }
        }
    }

    /// The microphone the Audio card currently shows: the selected input, else the default
    /// input, else the first reported input.
    pub fn microphone(&self) -> Option<&laqtah_contract::AudioSource> {
        let capabilities = self.capabilities.as_ref()?;
        let selected = self.defaults.as_ref()?;
        let microphones: Vec<&laqtah_contract::AudioSource> = capabilities
            .audio_sources
            .iter()
            .filter(|source| {
                matches!(source.kind, AudioSourceKind::DefaultInput | AudioSourceKind::Input)
            })
            .collect();
        microphones
            .iter()
            .copied()
            .find(|source| selected.capture.audio_source_ids.contains(&source.id))
            .or_else(|| {
                microphones
                    .iter()
                    .copied()
                    .find(|source| source.kind == AudioSourceKind::DefaultInput)
            })
            .or_else(|| microphones.first().copied())
    }

    /// Whether the microphone the card shows is part of the next recording.
    pub fn microphone_enabled(&self) -> bool {
        self.microphone().is_some_and(|source| {
            self.defaults
                .as_ref()
                .is_some_and(|defaults| defaults.capture.audio_source_ids.contains(&source.id))
        })
    }

    /// Poll only while the live Audio page can sensibly show a level: microphone enabled and no
    /// recording using the input.
    fn mic_test_should_poll(&self) -> bool {
        self.audio_page_open()
            && self.connection == Connection::Ready
            && !self.running()
            && self.defaults.is_some()
            && self.microphone_enabled()
    }

    fn reset_mic_test(&mut self) -> bool {
        let was_active = self.mic_level != 0
            || self.mic_level_reason.is_some()
            || self.mic_level_polled_at.is_some()
            || self.mic_level_request.is_some()
            || self.mic_level_id.is_some();
        if !was_active {
            return false;
        }
        self.mic_level_token = self.mic_level_token.wrapping_add(1);
        self.mic_level = 0;
        self.mic_level_reason = None;
        self.mic_level_polled_at = None;
        self.mic_level_id = None;
        self.mic_level_request = None;
        true
    }

    /// Sends at most one MicLevel request per interval. The request is tiny and the controller
    /// answers from an atomic, so a slow frame cannot build a queue of meter polls.
    fn poll_mic_level_if_due(&mut self) -> bool {
        if !self.mic_test_should_poll() {
            return self.reset_mic_test();
        }
        let Some(id) = self.microphone().map(|source| source.id.clone()) else {
            return self.reset_mic_test();
        };
        let now = Instant::now();
        if self.mic_level_id.as_deref() != Some(id.as_str()) {
            self.mic_level_token = self.mic_level_token.wrapping_add(1);
            self.mic_level = 0;
            self.mic_level_reason = None;
            self.mic_level_polled_at = Some(now);
            self.mic_level_id = Some(id);
            self.mic_level_request = None;
            return true;
        }
        if self.mic_level_request.is_some()
            || self
                .mic_level_polled_at
                .is_some_and(|last| now.saturating_duration_since(last) < MIC_LEVEL_INTERVAL)
        {
            return false;
        }
        self.mic_level_token = self.mic_level_token.wrapping_add(1);
        let token = self.mic_level_token;
        if self
            .actions
            .as_ref()
            .is_some_and(|actions| actions.send(Action::MicLevel { id, token }).is_ok())
        {
            self.mic_level_request = Some(token);
            self.mic_level_polled_at = Some(now);
        }
        false
    }

    fn microphone_ids(&self) -> Vec<String> {
        self.capabilities.as_ref().map_or_else(Vec::new, |capabilities| {
            capabilities
                .audio_sources
                .iter()
                .filter(|source| {
                    matches!(source.kind, AudioSourceKind::DefaultInput | AudioSourceKind::Input)
                })
                .map(|source| source.id.clone())
                .collect()
        })
    }

    /// Moves one source's capture level. A running session applies it live, so the slider is
    /// allowed even while `can_change_capture` is false for the other controls.
    pub fn change_audio_volume(&mut self, id: String, percent: u8) {
        if self.connection != Connection::Ready || self.settings_saving {
            return;
        }
        let percent = percent.min(laqtah_contract::AudioVolume::MAX_PERCENT);
        let unchanged = self
            .defaults
            .as_ref()
            .is_some_and(|defaults| defaults.capture.audio_volume(&id) == percent);
        if unchanged {
            return;
        }
        let previous = self.defaults.as_ref().map(|defaults| defaults.capture.audio_volume(&id));
        if let Some(defaults) = self.defaults.as_mut() {
            defaults.capture.set_audio_volume(&id, percent);
        }
        if !self.save_setting(Action::ChangeAudioVolume { id: id.clone(), percent }) {
            if let (Some(previous), Some(defaults)) = (previous, self.defaults.as_mut()) {
                defaults.capture.set_audio_volume(&id, previous);
            }
            self.notice = Some(Notice::error("Could not reach the recorder bridge."));
        }
    }

    pub fn can_change_capture(&self) -> bool {
        self.connection == Connection::Ready
            && self.capture.is_some()
            && !self.running()
            && self.pending.is_none()
            && !self.settings_saving
    }

    pub fn choose_library(&mut self, tx: &mut rune::Tx) {
        if !self.can_change_capture() {
            return;
        }
        tx.open_folder(
            rune::FileDialogOptions {
                title: "Choose Laqtah library folder".into(),
                directory: self.library.as_ref().map(|info| (&info.root).into()),
                ..Default::default()
            },
            |state: &mut State, result, _| match result {
                Ok(Some(path)) if state.can_change_capture() => {
                    match path.into_os_string().into_string() {
                        Ok(root) => {
                            let _ = state.save_setting(Action::SetLibrary(root));
                        }
                        Err(_) => {
                            state.apply(Update::Error(
                                "The folder path must be valid Unicode.".into(),
                            ));
                        }
                    }
                }
                Ok(Some(_)) => {
                    state.apply(Update::Error(
                        "Stop recording before changing the library folder.".into(),
                    ));
                }
                Ok(None) => {}
                Err(error) => {
                    state
                        .apply(Update::Error(format!("Could not open the folder picker: {error}")));
                }
            },
        );
    }

    fn save_setting(&mut self, action: Action) -> bool {
        if self.actions.as_ref().is_some_and(|actions| actions.send(action).is_ok()) {
            self.settings_saving = true;
            self.notice = None;
            true
        } else {
            false
        }
    }

    pub fn set_storage_limit(&mut self, gigabytes: u32) {
        if self.connection == Connection::Ready && !self.settings_saving {
            self.save_setting(Action::SetStorageLimit(gigabytes));
        }
    }

    pub fn set_trash_retention_days(&mut self, days: u32) {
        if self.connection == Connection::Ready && !self.settings_saving {
            self.save_setting(Action::SetTrashRetentionDays(days));
        }
    }

    pub fn retry(&mut self) {
        self.connection = Connection::Connecting;
        self.connection_error = None;
        if !self.send(Action::Retry, None) {
            self.connection = Connection::Offline;
            self.connection_error = Some("Could not reach the recorder bridge.".into());
        }
    }

    /// True while an audio-settings surface is on screen. The first-run setup reuses the same
    /// audio card, so it keeps the source list and meter just as fresh as Settings → Audio.
    fn audio_page_open(&self) -> bool {
        (self.view == View::Settings && self.settings_section == SettingsSection::Audio)
            || self.onboarding == Some(OnboardingStep::Setup)
    }

    fn capabilities_refresh_interval(&self) -> Duration {
        if self.audio_watch_active {
            CAPABILITIES_REFRESH_INTERVAL
        } else {
            CAPABILITIES_FALLBACK_INTERVAL
        }
    }

    fn capabilities_refresh_due(&self, now: Instant, interval: Duration) -> bool {
        self.last_capabilities_refresh
            .is_none_or(|last| now.saturating_duration_since(last) >= interval)
    }

    /// Queues a capabilities request and records when it went out.
    ///
    /// Capability refreshes are quiet: they never set `pending`, never show a toast and never
    /// replace a notice. The request only updates the source and device lists when the reply
    /// lands. Offline windows keep the throttle empty, so the first refresh after reconnecting
    /// is immediate.
    pub fn refresh_capabilities(&mut self) {
        if self.connection != Connection::Ready {
            return;
        }
        if self
            .actions
            .as_ref()
            .is_some_and(|actions| actions.send(Action::RefreshCapabilities).is_ok())
        {
            self.last_capabilities_refresh = Some(Instant::now());
        }
    }

    /// The fallback poll. Events from the bridge are the normal path; this catches a missed
    /// event (or runs slowly when no audio-event watcher is available).
    fn refresh_audio_capabilities_if_due(&mut self) {
        let now = Instant::now();
        if self.audio_page_open()
            && self.capabilities_refresh_due(now, self.capabilities_refresh_interval())
        {
            self.refresh_capabilities();
        }
    }

    pub fn select_settings_section(&mut self, section: SettingsSection) {
        self.settings_section = section;
        self.settings_search = rune::TextEdit::new("");
        self.settings_menu = None;
        if section == SettingsSection::Audio {
            // Entering the page always asks once, even if a fallback poll ran a moment ago.
            self.last_capabilities_refresh = None;
            self.refresh_capabilities();
        } else {
            self.reset_mic_test();
        }
        if section == SettingsSection::Environment {
            self.refresh_update_status();
        }
    }

    /// Loads the saved look for a real window and applies its native colour scheme. Headless
    /// renders and tests keep the deterministic defaults unless a scene sets them.
    pub(crate) fn load_appearance(&mut self) {
        self.appearance = AppearancePreferences::load();
        self.persist_appearance = true;
        self.apply_color_scheme();
    }

    /// Loads the saved editor panel sizes for a real window. Headless renders and tests keep
    /// the deterministic defaults unless a scene sets them.
    pub(crate) fn load_editor_layout(&mut self) {
        let layout = EditorLayoutPreferences::load();
        self.editor.assets_w = layout.assets_width;
        self.editor.inspector_w = layout.inspector_width;
        self.editor.timeline_h = layout.timeline_height;
        self.persist_editor_layout = true;
    }

    /// Whether the window should draw dark, following the OS only when Appearance is System.
    pub fn effective_dark(&self, system_dark: bool) -> bool {
        self.appearance.appearance.dark(system_dark)
    }

    /// Whether this commit reduces motion, following the OS only when Motion is System.
    pub fn effective_reduced_motion(&self, system_reduced: bool) -> bool {
        self.appearance.motion.reduced(system_reduced)
    }

    /// Select System, Light or Dark. Light and Dark also set the native window scheme so
    /// title bars, menus and dialogs agree with the page.
    pub fn set_appearance(&mut self, mode: AppearanceMode) {
        if self.appearance.appearance == mode {
            return;
        }
        self.appearance.appearance = mode;
        self.apply_color_scheme();
        self.save_appearance();
    }

    /// Select OpenCode, Neutral or Palette.
    pub fn set_theme(&mut self, theme: ThemeChoice) {
        if self.appearance.theme == theme {
            return;
        }
        self.appearance.theme = theme;
        self.save_appearance();
    }

    /// Select the seed colours shown while Palette is active.
    pub fn set_palette_preset(&mut self, preset: PalettePreset) {
        if self.appearance.palette == preset {
            return;
        }
        self.appearance.palette = preset;
        self.save_appearance();
    }

    /// Select System, Full or Reduced motion. The view applies this before building, so the
    /// controls and the app's own hover preview use it in the same frame.
    pub fn set_motion(&mut self, motion: MotionChoice) {
        if self.appearance.motion == motion {
            return;
        }
        self.appearance.motion = motion;
        self.save_appearance();
    }

    fn apply_color_scheme(&self) {
        if let Some(handle) = &self.handle {
            handle.set_color_scheme(crate::theme::color_scheme(self.appearance.appearance));
        }
    }

    fn save_appearance(&self) {
        if self.persist_appearance {
            self.appearance.save();
        }
    }

    pub fn show(&mut self, view: View) {
        if view == View::Editor && self.view == View::Viewer {
            self.edit_clip();
            return;
        }
        if view != self.view {
            self.commit_live_edit();
            self.clear_clip();
            self.stop_hover_preview();
        }
        if view != View::Settings {
            self.reset_mic_test();
        }
        self.view = view;
        self.close_recording_menu();
        self.close_quality_menu();
        self.close_replay_menu();
        if view != View::Library {
            self.library_menu = None;
        }
        if view != View::Settings {
            self.settings_search = rune::TextEdit::new("");
            self.audio_sources_expanded = false;
        }
        if view == View::Settings {
            self.send(Action::ReadSettings, self.pending);
            // Opening Settings on the Audio page (startup, deep link or the recording menu)
            // refreshes sources at once. A section click just before this call already did it,
            // so the short throttle folds the two into one request.
            if self.settings_section == SettingsSection::Audio
                && self.capabilities_refresh_due(Instant::now(), CAPABILITIES_REFRESH_INTERVAL)
            {
                self.refresh_capabilities();
            }
            if self.settings_section == SettingsSection::Environment {
                self.refresh_update_status();
            }
        }
        if view == View::Library {
            self.send(Action::Refresh, self.pending);
            self.request_thumbnails();
        }
    }

    /// Asks the controller for the stills the library shows. The controller makes them once and
    /// caches them, so a second look is free.
    pub fn request_thumbnails(&mut self) {
        if self.connection != Connection::Ready {
            return;
        }
        let wanted: Vec<String> = self
            .clips
            .iter()
            .filter(|clip| {
                !self.asked.contains(&clip.clip_id) && !self.thumbnails.contains_key(&clip.clip_id)
            })
            .map(|clip| clip.clip_id.clone())
            .collect();
        for clip_id in wanted {
            if self.send(Action::Thumbnail(clip_id.clone()), None) {
                self.asked.insert(clip_id);
            }
        }
    }

    fn library_root_dir(&self) -> Option<std::path::PathBuf> {
        let root = std::path::PathBuf::from(&self.library.as_ref()?.root);
        root.is_dir().then_some(root)
    }

    /// Re-reads standalone editor drafts from the current library root.
    pub fn reload_drafts(&mut self) {
        if self.active_draft_id.is_some() {
            return;
        }
        let Some(root) = self.library_root_dir() else {
            self.drafts.clear();
            return;
        };
        self.drafts = edit_helpers::list_drafts(&root);
    }

    fn persist_draft(&mut self, draft: &EditorDraft) {
        if !self.persist_edits {
            return;
        }
        let Some(root) = self.library_root_dir() else {
            return;
        };
        let _ = draft_save_queue().send((root, draft.clone()));
    }

    fn create_draft_record(&mut self, clip_id: String, mut edits: EditModel) -> EditorDraft {
        let now = unix_now();
        edits.clip_id = clip_id.clone();
        let draft = EditorDraft {
            draft_id: format!("draft-{}", laqtah_storage::storage::new_clip_id()),
            clip_id,
            created_at_unix: now,
            updated_at_unix: now,
            edits,
        };
        self.drafts.push(draft.clone());
        self.active_draft_id = Some(draft.draft_id.clone());
        self.persist_draft(&draft);
        draft
    }

    fn finish_new_draft(&mut self, prepared: PreparedClip, mut edits: EditModel) {
        crate::editor::prepare_loaded_edits(&mut edits, prepared.duration_seconds);
        self.creating_new_draft = false;
        let draft = self.create_draft_record(prepared.clip_id.clone(), edits);
        self.editor_loaded(prepared, draft.edits);
    }

    /// Starts a fresh standalone draft for a recording, leaving the source clip untouched.
    pub(crate) fn begin_new_draft_for_clip(&mut self, clip_id: String) {
        self.graphic_pixels.clear();
        self.graphic_source_paths.clear();
        self.preview = None;
        self.prepared = None;
        self.edits = None;
        self.editor_strip = None;
        self.preview_generation = 0;
        self.history = edit_helpers::History::default();
        self.notice = None;
        self.editor.reset_for_clip();
        self.active_draft_id = None;
        self.pending_draft_edits = None;
        self.new_draft_base = None;
        self.creating_new_draft = true;
        self.persist_edits = true;
        self.selected_clip = Some(clip_id.clone());
        self.view = View::Editor;
        if self.connection == Connection::Ready {
            self.send(Action::OpenClip(clip_id), None);
        } else {
            self.notice = Some(Notice::error("The recorder is offline; connect to edit clips."));
        }
    }

    /// Whether a source preparation reply still belongs to the open editor session.
    fn editor_wants_source(&self, clip_id: &str) -> bool {
        if self.editor.pending_external.as_deref() == Some(clip_id) {
            return true;
        }
        self.edits
            .as_ref()
            .is_some_and(|edits| edits.sources.iter().any(|source| source == clip_id))
    }

    /// Opens a saved standalone draft in the timeline editor.
    pub fn open_draft(&mut self, draft_id: String) {
        self.stop_hover_preview();
        self.library_menu = None;
        self.draft_delete_confirm = None;
        let Some(draft) = self.drafts.iter().find(|draft| draft.draft_id == draft_id).cloned()
        else {
            return;
        };
        if !self.clips.iter().any(|clip| clip.clip_id == draft.clip_id) {
            self.notice = Some(Notice::error("The source clip for this draft is missing."));
            return;
        }
        self.clear_clip();
        self.selected_clip = Some(draft.clip_id.clone());
        self.active_draft_id = Some(draft.draft_id.clone());
        self.pending_draft_edits = Some(draft.clone());
        self.creating_new_draft = false;
        self.new_draft_base = None;
        self.persist_edits = true;
        self.view = View::Editor;
        self.notice = None;
        self.editor.reset_for_clip();
        if self.connection == Connection::Ready && self.actions.is_some() {
            self.preview = None;
            self.send(Action::OpenClip(draft.clip_id.clone()), None);
        } else {
            self.notice = Some(Notice::error("The recorder is offline; connect to edit drafts."));
        }
    }

    pub fn ask_delete_draft(&mut self, draft_id: String) {
        if self.drafts.iter().any(|draft| draft.draft_id == draft_id) {
            self.draft_delete_confirm = Some(draft_id);
        }
    }

    pub fn cancel_delete_draft(&mut self) {
        self.draft_delete_confirm = None;
    }

    pub fn confirm_delete_draft(&mut self) {
        let Some(draft_id) = self.draft_delete_confirm.take() else {
            return;
        };
        if self.active_draft_id.as_deref() == Some(draft_id.as_str()) {
            return;
        }
        let Some(index) = self.drafts.iter().position(|draft| draft.draft_id == draft_id) else {
            return;
        };
        let draft = self.drafts.remove(index);
        if let Some(root) = self.library_root_dir()
            && edit_helpers::draft_exists(&root, &draft_id)
            && let Err(error) = edit_helpers::trash_draft(&root, &draft_id)
        {
            self.drafts.insert(index, draft);
            self.notice = Some(Notice::error(format!("Could not delete draft: {error:#}")));
            return;
        }
        self.notice = Some(Notice::deleted_draft(draft));
    }

    /// Restores a draft from the undo notice, preferring the durable trash entry.
    pub fn restore_deleted_draft(&mut self, draft: EditorDraft) {
        if self.active_draft_id.as_deref() == Some(draft.draft_id.as_str()) {
            return;
        }
        let restored = if let Some(root) = self.library_root_dir() {
            match edit_helpers::restore_draft(&root, &draft.draft_id) {
                Ok(restored) => restored,
                Err(_) => {
                    let existing = edit_helpers::list_drafts(&root)
                        .into_iter()
                        .find(|saved| saved.draft_id == draft.draft_id);
                    if let Some(existing) = existing {
                        existing
                    } else if let Err(error) = edit_helpers::save_draft(&root, &draft) {
                        self.notice =
                            Some(Notice::error(format!("Could not restore draft: {error:#}")));
                        return;
                    } else {
                        draft
                    }
                }
            }
        } else {
            draft
        };
        if let Some(existing) =
            self.drafts.iter_mut().find(|current| current.draft_id == restored.draft_id)
        {
            *existing = restored;
        } else {
            self.drafts.push(restored);
        }
        self.drafts.sort_by(|a, b| {
            b.updated_at_unix
                .cmp(&a.updated_at_unix)
                .then_with(|| b.created_at_unix.cmp(&a.created_at_unix))
        });
        self.notice = Some(Notice::info("Draft restored"));
    }

    /// Opens the saved recording in the Library viewer.
    pub fn open_viewer(&mut self, id: String) {
        let keep_fullscreen = self.viewer_fullscreen && self.view == View::Viewer;
        self.stop_hover_preview();
        self.library_menu = None;
        self.clear_clip();
        self.viewer_fullscreen = keep_fullscreen;
        self.selected_clip = Some(id);
        self.notice = None;
        if self.selected().is_none() {
            return;
        }
        self.view = View::Viewer;
        self.open_native_viewer();
        if let Some(clip) = self.selected().cloned() {
            self.viewer_strip = Some(Filmstrip::start(
                std::path::PathBuf::from(&clip.path),
                clip.duration_seconds,
                clip.width,
                clip.height,
                clip.fps,
                self.viewer_waker.clone(),
            ));
            let _ = self.sync_viewer_timeline_for_clip(&clip, self.viewer_timeline.lane_width());
        }
        // Trim edits stay tiny; the viewer reads the saved model first and requests cached
        // playback tracks on first play, so browsing clips never extracts audio.
        // Offline viewers still play the file and show the filmstrip.
        if self.connection == Connection::Ready
            && self.actions.is_some()
            && let Some(id) = self.selected_clip.clone()
        {
            self.send(Action::LoadClipEdits(id), None);
        }
    }

    /// Asks for the viewer's playback tracks when playback first needs them. The native player
    /// keeps using the default audio track until the mixer is ready.
    fn request_viewer_playback(&mut self) {
        if self.viewer_prepared.is_some()
            || self.viewer_playback_requested
            || self.viewer_audio_error.is_some()
        {
            return;
        }
        if self.connection == Connection::Ready
            && let Some(id) = self.selected_clip.clone()
            && self.send(Action::PrepareViewerPlayback(id), None)
        {
            self.viewer_playback_requested = true;
        }
    }

    /// Opens the saved file in Rune's native player. While track preparation is possible the
    /// native default mix starts muted, so a clip with saved mutes never briefly plays the wrong
    /// mix; the mixer takes over when ready and the native audio returns if preparation fails.
    fn open_native_viewer(&mut self) {
        self.viewer_media = None;
        self.viewer_media_state = None;
        let Some(clip) = self.selected() else { return };
        let player = rune::Player::file(Path::new(&clip.path));
        player.set_volume(f32::from(self.viewer_volume) / 100.0);
        player.set_muted(self.native_viewer_should_mute());
        if let Some(waker) = &self.viewer_waker {
            player.set_waker(waker.clone());
        }
        self.viewer_media_state = Some(player.state());
        self.viewer_media = Some(player);
    }

    fn reset_viewer_track_playback(&mut self) {
        self.viewer_prepared = None;
        self.viewer_audio = None;
        self.viewer_audio_active = false;
        self.viewer_audio_playing = false;
        self.viewer_audio_error = None;
        self.viewer_playback_requested = false;
        self.viewer_saved_edits = None;
    }

    /// Creates the viewer's track mixer from prepared playback tracks.
    fn attach_viewer_audio(&mut self, clip: PreparedClip) {
        let tracks = self
            .edits
            .as_ref()
            .filter(|edits| edits.clip_id == clip.clip_id)
            .map(|edits| edits.tracks.clone())
            .unwrap_or_default();
        let volume = if self.preview_muted { 0.0 } else { f32::from(self.viewer_volume) / 100.0 };
        let has_tracks = !clip.tracks.is_empty();
        self.viewer_prepared = Some(clip.clone());
        self.viewer_audio = None;
        self.viewer_audio_active = false;
        self.viewer_audio_playing = false;
        self.viewer_audio_error = None;
        self.viewer_playback_requested = true;
        if has_tracks {
            self.viewer_audio = Some(ViewerAudio::open(clip, tracks, volume));
        } else {
            // No prepared tracks: fall back to the native player's own mix.
            if let Some(player) = &self.viewer_media {
                player.set_volume(f32::from(self.viewer_volume) / 100.0);
                player.set_muted(self.native_viewer_should_mute());
            }
        }
    }

    /// Whether Rune's native player must stay silent: either the user muted it, the track mixer
    /// owns playback, or the prepared tracks are still on their way. Until preparation finishes
    /// the native default mix could leak muted or wrong per-track audio.
    fn native_viewer_should_mute(&self) -> bool {
        self.preview_muted
            || self.viewer_audio_active
            || (self.connection == Connection::Ready
                && self.actions.is_some()
                && self.viewer_audio_error.is_none()
                && self.viewer_prepared.as_ref().is_none_or(|clip| !clip.tracks.is_empty()))
    }

    /// Applies the viewer's current volume and mute state to the native player and track mixer.
    fn sync_viewer_audio_volume(&mut self) {
        let volume = if self.preview_muted { 0.0 } else { f32::from(self.viewer_volume) / 100.0 };
        if let Some(audio) = &self.viewer_audio {
            audio.set_volume(volume);
        }
        if let Some(player) = &self.viewer_media {
            if self.viewer_audio_active {
                // The mixer owns audible playback; the native player keeps its video clock.
                player.set_muted(true);
            } else {
                player.set_volume(f32::from(self.viewer_volume) / 100.0);
                player.set_muted(self.native_viewer_should_mute());
            }
        }
    }

    /// Starts the track mixer at a playhead position, applying the current edits first.
    fn start_viewer_audio_at(&mut self, seconds: f64) {
        if !self.viewer_audio_active {
            return;
        }
        let tracks = self
            .edits
            .as_ref()
            .filter(|edits| self.selected_clip.as_deref() == Some(edits.clip_id.as_str()))
            .map(|edits| edits.tracks.clone());
        if let Some(audio) = &self.viewer_audio {
            if let Some(tracks) = tracks.as_deref() {
                audio.mix(tracks);
            }
            audio.play_at(seconds.max(0.0));
        }
        self.viewer_audio_playing = true;
    }

    fn pause_viewer_audio(&mut self) {
        if let Some(audio) = &self.viewer_audio {
            audio.pause();
        }
        self.viewer_audio_playing = false;
    }

    fn seek_viewer_audio(&mut self, seconds: f64) {
        if self.viewer_audio_active
            && let Some(audio) = &self.viewer_audio
        {
            audio.seek(seconds);
        }
    }

    pub fn back_to_library(&mut self, tx: &mut rune::Tx) {
        if self.viewer_save_dialog {
            self.viewer_save_dialog = false;
            return;
        }
        if self.viewer_trim_job_running() {
            return;
        }
        if self.viewer_fullscreen {
            self.toggle_viewer_fullscreen(tx);
            return;
        }
        self.clear_clip();
        self.view = View::Library;
        self.notice = None;
        tx.scroll_to_y("clip-grid", self.library_scroll.get());
    }

    pub fn toggle_viewer_fullscreen(&mut self, tx: &mut rune::Tx) {
        if self.viewer_trim_edge.is_some() {
            self.end_viewer_trim_drag(true);
        }
        self.viewer_fullscreen = !self.viewer_fullscreen;
        self.viewer_audio_menu = false;
        self.viewer_trim_edge = None;
        self.viewer_scrub = None;
        self.close_recording_menu();
        self.close_quality_menu();
        self.close_replay_menu();
        tx.toggle_full_screen();
        tx.focus("viewer-fullscreen", false);
    }

    pub fn toggle_viewer_audio_menu(&mut self) {
        self.viewer_audio_menu = !self.viewer_audio_menu;
    }

    pub fn close_viewer_audio_menu(&mut self) {
        self.viewer_audio_menu = false;
    }

    /// Toggles one track's waveform overlay on the viewer timeline. Clicking the active track's
    /// waveform icon again hides it; clicking another track switches the source and shows it.
    pub fn toggle_viewer_waveform_track(&mut self, stream_index: u32) {
        if self.view != View::Viewer {
            return;
        }
        if self.viewer_show_waveform && self.viewer_waveform_track == Some(stream_index) {
            self.viewer_show_waveform = false;
            return;
        }
        self.viewer_waveform_track = Some(stream_index);
        self.viewer_show_waveform = true;
        self.request_viewer_playback();
    }

    pub fn edit_clip(&mut self) {
        if let Some(id) = self.selected_clip.clone() {
            let base = self.edits.clone().filter(|edits| edits.clip_id == id);
            self.preview_generation = 0;
            self.preview_muted = false;
            self.persist_edits = true;
            self.viewer_audio_menu = false;
            self.viewer_media = None;
            self.viewer_media_state = None;
            self.reset_viewer_track_playback();
            self.viewer_timeline.reset();
            self.viewer_strip = None;
            self.viewer_strip_generation = 0;
            self.view = View::Editor;
            self.editor.reset_for_clip();
            self.active_draft_id = None;
            self.pending_draft_edits = None;
            self.new_draft_base = base;
            self.creating_new_draft = true;
            // The editor reuses the prepared playback tracks the viewer cached.
            if self.prepared.is_none() {
                self.preview = None;
                self.send(Action::OpenClip(id), self.pending);
            } else if let Some(prepared) = self.prepared.clone() {
                let base = self
                    .new_draft_base
                    .take()
                    .filter(|edits| edits.clip_id == prepared.clip_id)
                    .unwrap_or_else(|| edit_helpers::load(&prepared));
                self.finish_new_draft(prepared, base);
            }
        }
    }

    pub fn retry_viewer(&mut self) {
        if self.selected().is_some() {
            self.viewer_scrub = None;
            self.viewer_audio = None;
            self.viewer_audio_active = false;
            self.viewer_audio_playing = false;
            self.viewer_audio_error = None;
            self.viewer_playback_requested = self.viewer_prepared.is_some();
            self.open_native_viewer();
            if let Some(prepared) = self.viewer_prepared.clone() {
                self.attach_viewer_audio(prepared);
            }
        }
    }

    /// Reconciles Rune's timeline model and viewport with one viewer clip for this frame.
    pub fn sync_viewer_timeline_for_clip(
        &self,
        clip: &ClipSummary,
        lane_width: f32,
    ) -> ViewerTimelineReadout {
        let duration = clip.duration_seconds;
        let trim = self
            .edits
            .as_ref()
            .filter(|edits| edits.clip_id == clip.clip_id)
            .map_or((0.0, duration), |edits| (edits.trim_start, edits.trim_end));
        self.viewer_timeline.sync(
            &clip.clip_id,
            duration,
            trim,
            lane_width,
            VIEWER_TIMELINE_LANE_HEIGHT,
            self.playhead(),
        )
    }

    /// Reconciles Rune's timeline with the selected viewer clip at the measured lane width.
    pub fn sync_viewer_timeline(&self, lane_width: f32) -> Option<ViewerTimelineReadout> {
        let clip = self.selected()?;
        Some(self.sync_viewer_timeline_for_clip(clip, lane_width))
    }

    fn sync_viewer_timeline_current(&self) -> Option<ViewerTimelineReadout> {
        let clip = self.selected()?;
        let lane_width = self.viewer_timeline.lane_width();
        Some(self.sync_viewer_timeline_for_clip(clip, lane_width))
    }

    /// Maps a lane-local pointer x to the viewer's clamped playback position using Rune's
    /// timeline transform.
    pub fn viewer_position_at_lane_x(&self, x: f32, lane_width: f32) -> f64 {
        let _ = self.sync_viewer_timeline(lane_width);
        let seconds = self.viewer_timeline.x_to_seconds(x);
        self.clamp_viewer_position(seconds)
    }

    /// Applies trim bounds to the in-memory viewer edits and bumps the edit version when they
    /// changed.
    fn apply_viewer_trim_timing(&mut self, start: f64, end: f64) -> bool {
        let Some(edits) = self.edits.clone() else { return false };
        let duration = self
            .selected()
            .map(|clip| clip.duration_seconds)
            .filter(|duration| duration.is_finite() && *duration > 0.0)
            .unwrap_or(0.0);
        if duration <= 0.0 {
            return false;
        }
        let mut next = edits.clone();
        next.trim_start = start.clamp(0.0, (duration - edit_helpers::MIN_TRIM_SECONDS).max(0.0));
        next.trim_end = end.clamp(next.trim_start + edit_helpers::MIN_TRIM_SECONDS, duration);
        if next.trim_start == edits.trim_start && next.trim_end == edits.trim_end {
            return false;
        }
        next.version = edits.version.saturating_add(1);
        let saved_trim =
            self.viewer_saved_edits.as_ref().map(|saved| (saved.trim_start, saved.trim_end));
        self.viewer_trim_dirty = saved_trim.is_none_or(|(saved_start, saved_end)| {
            (next.trim_start - saved_start).abs() > 1e-6 || (next.trim_end - saved_end).abs() > 1e-6
        });
        self.edits = Some(next);
        self.update_preview_mix();
        true
    }

    /// Moves the viewer's trim handles. The edits stay in memory until Save trim is pressed.
    pub fn set_viewer_trim(&mut self, start: f64, end: f64) {
        if self.edits.is_none() {
            return;
        }
        let _ = self.apply_viewer_trim_timing(start, end);
        let _ = self.sync_viewer_timeline_current();
    }

    /// Starts a Rune-timeline trim transaction for one viewer handle.
    pub fn begin_viewer_trim_drag(&mut self, is_start: bool, lane_width: f32) {
        if self.edits.is_none() {
            return;
        }
        let _ = self.sync_viewer_timeline(lane_width);
        if self.viewer_timeline.begin_trim(is_start) {
            self.viewer_trim_edge = Some(is_start);
        }
    }

    /// Previews a trim drag from the pointer's cumulative travel using Rune's trim transaction.
    pub fn drag_viewer_trim(&mut self, delta_px: f32, lane_width: f32) {
        let Some(is_start) = self.viewer_trim_edge else { return };
        let _ = self.sync_viewer_timeline(lane_width);
        let Some(timing) = self.viewer_timeline.preview_trim_pixels(delta_px) else { return };
        let _ = self.apply_viewer_trim_timing(timing.start, timing.end);
        self.show_trim_edge(is_start);
    }

    /// Commits or rolls back the active Rune trim transaction, then settles the playhead on the
    /// edge that was dragged.
    pub fn end_viewer_trim_drag(&mut self, cancelled: bool) {
        let Some(is_start) = self.viewer_trim_edge.take() else { return };
        if cancelled {
            if let Some(timing) = self.viewer_timeline.cancel_trim() {
                let _ = self.apply_viewer_trim_timing(timing.start, timing.end);
            }
            let edge = self
                .edits
                .as_ref()
                .map(|edits| if is_start { edits.trim_start } else { edits.trim_end })
                .unwrap_or(0.0);
            self.viewer_scrub = None;
            self.pause_viewer_audio();
            self.seek_viewer_audio(edge);
            if let Some(player) = &self.viewer_media {
                player.pause();
                player.seek_fast(edge);
            }
            let _ = self.sync_viewer_timeline_current();
            return;
        }
        match self.viewer_timeline.commit_trim() {
            Some(TrimCommit::Committed(timing)) | Some(TrimCommit::Rejected(timing)) => {
                let _ = self.apply_viewer_trim_timing(timing.start, timing.end);
            }
            None => {}
        }
        let edge = self
            .edits
            .as_ref()
            .map(|edits| if is_start { edits.trim_start } else { edits.trim_end })
            .unwrap_or(0.0);
        self.seek(edge);
        let _ = self.sync_viewer_timeline_current();
    }

    /// Shows the frame at the trim edge that just moved, so the playhead follows the handle
    /// instead of staying where it was.
    pub fn show_trim_edge(&mut self, start: bool) {
        let Some(edge) =
            self.edits.as_ref().map(|edits| if start { edits.trim_start } else { edits.trim_end })
        else {
            return;
        };
        self.viewer_scrub = Some(edge);
        // Trimming is a still-frame operation: pause so the playhead stays on the handle.
        self.pause_viewer_audio();
        self.seek_viewer_audio(edge);
        if let Some(player) = &self.viewer_media {
            player.pause();
            player.seek_fast(edge);
        }
        let _ = self.sync_viewer_timeline_current();
    }

    /// Seeks the still frame and track mixer while dragging the viewer scrubber.
    pub fn scrub_viewer_fast(&mut self, seconds: f64) {
        self.seek_viewer_audio(seconds);
        if let Some(player) = &self.viewer_media {
            player.seek_fast(seconds);
        }
        if self.view == View::Viewer {
            let _ = self.sync_viewer_timeline_current();
        }
    }

    /// The viewer's allowed playback range, when the clip's edits are loaded.
    pub fn viewer_trim_bounds(&self) -> Option<(f64, f64)> {
        self.edits
            .as_ref()
            .map(|edits| (edits.trim_start, edits.trim_end))
            .filter(|(start, end)| end > start)
    }

    /// Keeps a viewer seek inside the trimmed range.
    pub fn clamp_viewer_position(&self, seconds: f64) -> f64 {
        self.viewer_trim_bounds().map_or(seconds, |(start, end)| seconds.clamp(start, end))
    }

    /// Path of the video whose edits are currently open.
    pub(crate) fn current_video_path(&self) -> Option<std::path::PathBuf> {
        self.prepared
            .as_ref()
            .map(|prepared| std::path::PathBuf::from(&prepared.path))
            .or_else(|| self.selected().map(|clip| std::path::PathBuf::from(&clip.path)))
    }

    /// Shows a short-lived toast above the window and wakes the poll to dismiss it.
    pub fn show_toast(&mut self, tx: &mut rune::Tx, message: impl Into<String>, error: bool) {
        let until = tx.clock() + 3.0;
        self.toast = Some(ToastNotice { message: message.into(), error });
        self.toast_until = Some(until);
        tx.wake_at(until);
    }

    /// Shows the viewer controls and resets the auto-hide countdown while playing.
    pub fn reveal_viewer_controls(&mut self, tx: &mut rune::Tx) {
        if self.view != View::Viewer || self.viewer_media.is_none() {
            return;
        }
        self.viewer_controls_shown = true;
        if self.viewer_media.as_ref().is_some_and(|player| player.is_playing()) {
            let deadline = tx.clock() + VIEWER_CONTROLS_HIDE_AFTER;
            self.viewer_controls_deadline = Some(deadline);
            tx.wake_at(deadline);
        } else {
            self.viewer_controls_deadline = None;
        }
    }

    /// When the auto-hide timer should next wake the app, if controls are counting down.
    pub fn viewer_controls_wake_at(&self) -> Option<f64> {
        self.viewer_controls_deadline
    }

    /// Whether the viewer is encoding an update or a new trimmed clip.
    pub fn viewer_trim_job_running(&self) -> bool {
        self.viewer_update_progress.is_some() || self.viewer_copy_progress.is_some()
    }

    /// Asks how to save the viewer's trim: update this clip or create a new trimmed clip.
    pub fn ask_save_trim(&mut self) {
        if self.edits.is_some() && self.viewer_trim_dirty && !self.viewer_trim_job_running() {
            self.viewer_save_dialog = true;
        }
    }

    pub fn close_save_trim_dialog(&mut self) {
        self.viewer_save_dialog = false;
    }

    /// Rewrites this clip's own video with the trimmed result and switches to it.
    pub fn update_viewer_clip(&mut self, tx: &mut rune::Tx) {
        self.viewer_save_dialog = false;
        if self.viewer_trim_job_running() {
            return;
        }
        let Some(edits) = self.edits.clone() else { return };
        let sent = self
            .actions
            .as_ref()
            .is_some_and(|actions| actions.send(Action::UpdateClipTrim(edits)).is_ok());
        if sent {
            self.viewer_update_progress = Some(0.0);
            self.viewer_trim_edge = None;
            if let Some(player) = &self.viewer_media {
                player.pause();
            }
            self.pause_viewer_audio();
        } else {
            self.show_toast(tx, "Could not start updating the clip.", true);
        }
    }

    /// Renders a trimmed MP4 copy as a new library clip, then switches to it.
    pub fn save_as_new_clip(&mut self, tx: &mut rune::Tx) {
        self.viewer_save_dialog = false;
        if self.viewer_trim_job_running() {
            return;
        }
        let Some(edits) = self.edits.clone() else { return };
        let sent = self
            .actions
            .as_ref()
            .is_some_and(|actions| actions.send(Action::SaveClipCopy(edits)).is_ok());
        if sent {
            self.viewer_copy_progress = Some(0.0);
            self.viewer_trim_edge = None;
            if let Some(player) = &self.viewer_media {
                player.pause();
            }
            self.pause_viewer_audio();
        } else {
            self.show_toast(tx, "Could not start creating the new clip.", true);
        }
    }

    pub fn set_viewer_volume(&mut self, volume: u8) {
        self.viewer_volume = volume.min(100);
        // Zero volume is muted; raising it again unmutes so the slider and icon stay in sync.
        self.preview_muted = self.viewer_volume == 0;
        self.sync_viewer_audio_volume();
        self.update_preview_mix();
    }

    pub fn adjust_viewer_volume(&mut self, delta: i8) {
        let volume = self.viewer_volume.saturating_add_signed(delta).min(100);
        self.set_viewer_volume(volume);
    }

    pub fn open_clip_folder(&mut self) {
        let folder = self.selected().and_then(|clip| Path::new(&clip.path).parent());
        if let Some(folder) = folder.filter(|folder| folder.is_absolute()) {
            self.send(Action::OpenFolder(folder.to_owned()), self.pending);
        }
    }

    /// Leaves the viewer and shows the library filtered to one game (or the no-game bucket).
    pub fn show_library_game(&mut self, game: Option<&str>, tx: &mut rune::Tx) {
        self.library_search = rune::TextEdit::new("");
        self.library_favorites = false;
        self.library_game_filter =
            game.map_or(GameFilter::NoGame, |game| GameFilter::Game(game.to_owned()));
        self.library_menu = None;
        self.stop_hover_preview();
        self.clear_clip();
        self.view = View::Library;
        self.notice = None;
        self.library_scroll.set(0.0);
        tx.scroll_to_y("clip-grid", 0.0);
    }

    /// First press on Delete in the viewer asks for confirmation in place.
    pub fn ask_delete_clip(&mut self) {
        self.viewer_delete_confirm = true;
    }

    pub fn cancel_delete_clip(&mut self) {
        self.viewer_delete_confirm = false;
    }

    pub fn confirm_delete_clip(&mut self) {
        let Some(clip_id) = self.selected_clip.clone() else { return };
        self.viewer_delete_confirm = false;
        self.send(Action::DeleteClip(clip_id), None);
    }

    /// Undoes a soft delete by asking the controller to restore the clip from trash.
    pub fn restore_deleted_clip(&mut self, clip_id: String) {
        if self.connection != Connection::Ready {
            return;
        }
        self.send(Action::RestoreClip(clip_id), None);
    }

    /// Follows a save notice: opens the saved clip in the viewer when it is already in the
    /// library, else lands on the library so the refreshed list can show it.
    pub fn show_saved_clip(&mut self, clip_id: String) {
        if self.clips.iter().any(|clip| clip.clip_id == clip_id) {
            self.open_viewer(clip_id);
        } else {
            self.show(View::Library);
        }
    }

    /// Opens a folder named by a notice action without requiring a selected clip.
    pub fn open_notice_folder(&mut self, path: std::path::PathBuf) {
        if path.is_absolute() {
            self.send(Action::OpenFolder(path), self.pending);
        }
    }

    fn clear_clip(&mut self) {
        self.stop_hover_preview();
        self.viewer_details = false;
        self.viewer_fullscreen = false;
        self.viewer_audio_menu = false;
        self.viewer_show_waveform = false;
        self.viewer_waveform_track = None;
        self.viewer_scrub = None;
        self.viewer_media = None;
        self.viewer_media_state = None;
        self.reset_viewer_track_playback();
        self.viewer_timeline.reset();
        self.viewer_strip = None;
        self.viewer_strip_generation = 0;
        self.editor_strip = None;
        self.editor_strip_generation = 0;
        self.graphic_pixels.clear();
        self.graphic_source_paths.clear();
        self.open_on_load = false;
        self.selected_clip = None;
        self.prepared = None;
        self.preview = None;
        self.preview_generation = 0;
        self.edits = None;
        self.active_draft_id = None;
        self.pending_draft_edits = None;
        self.new_draft_base = None;
        self.creating_new_draft = false;
        self.draft_delete_confirm = None;
        self.history = edit_helpers::History::default();
        self.live_edit_origin = None;
        self.preview_muted = false;
        self.viewer_trim_edge = None;
        self.viewer_delete_confirm = false;
        self.viewer_trim_dirty = false;
        self.viewer_controls_shown = true;
        self.viewer_controls_deadline = None;
        self.viewer_save_dialog = false;
        self.viewer_copy_progress = None;
        self.viewer_update_progress = None;
    }

    /// Starts or stops the preview.
    pub fn toggle_play(&mut self) {
        if self.view == View::Viewer && self.viewer_media.is_some() {
            let bounds = self.viewer_trim_bounds();
            let position = self.playhead();
            let playing = self.viewer_media.as_ref().is_some_and(|player| player.is_playing());
            if playing {
                if let Some(player) = &self.viewer_media {
                    player.pause();
                }
                self.pause_viewer_audio();
            } else {
                let mut start = position;
                if let Some((start_bound, end_bound)) = bounds
                    && (position < start_bound - 0.01 || position >= end_bound - 0.01)
                {
                    self.viewer_scrub = Some(start_bound);
                    start = start_bound;
                    if let Some(player) = &self.viewer_media {
                        player.seek(start_bound);
                    }
                }
                if let Some(player) = &self.viewer_media {
                    player.play();
                }
                self.request_viewer_playback();
                self.start_viewer_audio_at(start);
            }
            self.viewer_media_state = self.viewer_media.as_ref().map(|player| player.state());
            self.viewer_controls_shown = true;
            self.viewer_controls_deadline = None;
            let _ = self.sync_viewer_timeline_current();
            return;
        }
        let Some(preview) = &self.preview else { return };
        if preview.playing() {
            preview.pause();
        } else {
            preview.play();
        }
    }

    /// Moves the playhead, in seconds.
    pub fn seek(&mut self, seconds: f64) {
        let seconds =
            if self.view == View::Viewer { self.clamp_viewer_position(seconds) } else { seconds };
        if self.view == View::Viewer && self.viewer_media.is_some() {
            // Keep the requested position visible until the native player reports the seek.
            self.viewer_scrub = Some(seconds);
            if let Some(player) = &self.viewer_media {
                player.seek(seconds);
            }
            self.seek_viewer_audio(seconds);
            let _ = self.sync_viewer_timeline_current();
            return;
        }
        if let Some(preview) = &self.preview {
            preview.seek(seconds);
        }
        if self.view == View::Viewer {
            let _ = self.sync_viewer_timeline_current();
        }
    }

    pub fn set_trim(&mut self, start: f64, end: f64) {
        let duration = self.prepared.as_ref().map(|clip| clip.duration_seconds).unwrap_or(f64::MAX);
        let Some(edits) = &mut self.edits else { return };
        edits.trim_start =
            start.clamp(0.0, (duration - laqtah_media::edits::MIN_TRIM_SECONDS).max(0.0));
        edits.trim_end =
            end.clamp(edits.trim_start + laqtah_media::edits::MIN_TRIM_SECONDS, duration);
        edits.version += 1;
    }

    pub fn set_trim_start(&mut self, seconds: f64) {
        self.change_edits(|edits| {
            edits.trim_start =
                seconds.clamp(0.0, (edits.trim_end - edit_helpers::MIN_TRIM_SECONDS).max(0.0));
        });
    }

    pub fn set_trim_end(&mut self, seconds: f64) {
        let Some(clip) = &self.prepared else { return };
        let duration = clip.duration_seconds;
        self.change_edits(|edits| {
            edits.trim_end = seconds
                .clamp((edits.trim_start + edit_helpers::MIN_TRIM_SECONDS).min(duration), duration);
        });
    }

    /// Applies one track-field edit in the viewer without committing pending trim handles.
    /// Continuous slider moves pass `persist = false`; release persists just the track change.
    fn edit_viewer_track(
        &mut self,
        stream_index: u32,
        persist: bool,
        change: impl FnOnce(&mut laqtah_contract::TrackEdit),
    ) {
        if self.view != View::Viewer {
            return;
        }
        let Some(current) = self.edits.clone() else { return };
        if self.selected_clip.as_deref() != Some(current.clip_id.as_str()) {
            return;
        }
        let Some(position) = current.tracks.iter().position(|t| t.stream_index == stream_index)
        else {
            return;
        };
        let mut next = current.clone();
        change(&mut next.tracks[position]);
        let changed = next.tracks[position] != current.tracks[position];
        if changed {
            next.version = current.version.saturating_add(1);
        }
        if persist {
            let mut saved =
                self.viewer_saved_edits.clone().filter(|saved| saved.clip_id == current.clip_id);
            if let Some(saved) = saved.as_mut() {
                if let Some(track) =
                    saved.tracks.iter_mut().find(|track| track.stream_index == stream_index)
                {
                    *track = next.tracks[position].clone();
                } else {
                    saved.tracks = next.tracks.clone();
                }
                saved.version = saved.version.saturating_add(1);
            } else {
                saved = Some(next.clone());
            }
            if let Some(saved) = &saved
                && let Some(video) = self.current_video_path()
                && let Err(error) = edit_helpers::save(saved, &video)
            {
                self.notice = Some(Notice::error(format!("Could not save edits: {error:#}")));
            }
            self.viewer_saved_edits = saved;
        }
        if changed {
            self.edits = Some(next);
            self.update_preview_mix();
        }
    }

    /// Toggles one track in the viewer and persists the track mute without committing any
    /// pending viewer trim handles. The clip keeps playing with the new mix immediately.
    pub fn toggle_viewer_track_mute(&mut self, stream_index: u32) {
        self.edit_viewer_track(stream_index, true, |track| track.muted = !track.muted);
    }

    /// Sets one viewer track's gain live while its slider is dragged; release persists it.
    pub fn viewer_set_track_volume_live(&mut self, stream_index: u32, volume: f32, done: bool) {
        let volume = if volume.is_finite() { volume.clamp(0.0, 2.0) } else { 1.0 };
        self.edit_viewer_track(stream_index, done, move |track| track.volume = volume);
    }

    pub fn toggle_preview_mute(&mut self) {
        if self.preview_muted || self.viewer_volume == 0 {
            self.preview_muted = false;
            if self.viewer_volume == 0 {
                self.viewer_volume = 100;
            }
        } else {
            self.preview_muted = true;
        }
        self.sync_viewer_audio_volume();
        self.update_preview_mix();
    }

    /// Applies a change for immediate preview during a continuous gesture without recording
    /// undo history or writing the edit record to disk. The first call captures the starting
    /// model for one coalesced history entry.
    pub(crate) fn live_edit(&mut self, change: impl FnOnce(&mut EditModel)) {
        let Some(current) = &self.edits else { return };
        let mut next = current.clone();
        change(&mut next);
        if next != *current {
            if self.live_edit_origin.is_none() {
                self.live_edit_origin = Some(current.clone());
            }
            self.apply_live_edits(next);
        }
    }

    pub(crate) fn apply_live_edits(&mut self, mut edits: EditModel) {
        if let Some(current) = &self.edits {
            edits.version = current.version.saturating_add(1);
        }
        self.edits = Some(edits);
        self.editor_refresh_filmstrip();
        crate::editor::clamp_selection(self);
        self.editor_refresh_graphic_pixels();
        self.update_preview_mix();
    }

    /// Ends a continuous gesture, recording one undo entry and persisting once if it changed.
    pub(crate) fn commit_live_edit(&mut self) {
        let Some(origin) = self.live_edit_origin.take() else { return };
        let Some(current) = self.edits.clone() else {
            self.edits = Some(origin);
            return;
        };
        if crate::editor::same_edit_content(&current, &origin) {
            let mut restored = origin;
            if let Some(previous) = &self.edits {
                restored.version = previous.version;
            }
            self.edits = Some(restored);
            self.update_preview_mix();
            return;
        }
        self.history.record(&origin);
        self.apply_edits(current);
    }

    pub(crate) fn editor_live_change(&mut self, done: bool, change: impl FnOnce(&mut EditModel)) {
        self.live_edit(change);
        if done {
            self.commit_live_edit();
        }
    }

    pub(crate) fn change_edits(&mut self, change: impl FnOnce(&mut EditModel)) {
        // Any discrete change finishes a pending typing or slider gesture first, so history
        // keeps the pre-gesture model as its undo point.
        self.commit_live_edit();
        let Some(current) = &self.edits else { return };
        let mut next = current.clone();
        change(&mut next);
        if next != *current {
            self.history.record(current);
            self.apply_edits(next);
        }
    }

    pub fn undo(&mut self) {
        self.commit_live_edit();
        if let Some(current) = &self.edits
            && let Some(previous) = self.history.undo(current)
        {
            self.apply_edits(previous);
            if matches!(
                self.editor.selection,
                crate::editor::EditorSelection::Segment(_) | crate::editor::EditorSelection::Gap(_)
            ) {
                self.editor.selection = crate::editor::EditorSelection::None;
                self.editor.inspector_tab = crate::editor::InspectorTab::General;
            }
            self.sync_editor_text_buffer();
        }
    }

    pub fn redo(&mut self) {
        self.commit_live_edit();
        if let Some(current) = &self.edits
            && let Some(next) = self.history.redo(current)
        {
            self.apply_edits(next);
            if matches!(
                self.editor.selection,
                crate::editor::EditorSelection::Segment(_) | crate::editor::EditorSelection::Gap(_)
            ) {
                self.editor.selection = crate::editor::EditorSelection::None;
                self.editor.inspector_tab = crate::editor::InspectorTab::General;
            }
            self.sync_editor_text_buffer();
        }
    }

    pub(crate) fn apply_edits(&mut self, mut edits: EditModel) {
        if let Some(current) = &self.edits {
            edits.version = current.version.saturating_add(1);
        }
        // Commit the small edit record before returning to Rune. Closing the window right
        // after an edit must not discard it or wait for unrelated controller jobs.
        if self.persist_edits {
            if let Some(draft_id) = self.active_draft_id.clone() {
                let now = unix_now();
                let updated =
                    self.drafts.iter_mut().find(|draft| draft.draft_id == draft_id).map(|draft| {
                        draft.edits = edits.clone();
                        draft.updated_at_unix = now;
                        draft.clone()
                    });
                if let Some(draft) = updated {
                    self.persist_draft(&draft);
                }
            } else if let Some(video) = self.current_video_path()
                && let Err(error) = edit_helpers::save(&edits, &video)
            {
                self.notice = Some(Notice::error(format!("Could not save edits: {error:#}")));
            }
        }
        self.edits = Some(edits);
        self.editor.timeline_view = self.editor_workspace_duration();
        self.editor_refresh_filmstrip();
        crate::editor::clamp_selection(self);
        self.editor_refresh_graphic_pixels();
        self.update_preview_mix();
    }

    pub(crate) fn update_preview_mix(&self) {
        if self.view == View::Viewer {
            // The viewer mixer plays the independent tracks while Rune's video keeps its own
            // clock; the custom preview stays paused and only supplies timeline frames.
            if let Some(edits) = &self.edits
                && self.selected_clip.as_deref() == Some(edits.clip_id.as_str())
                && let Some(audio) = &self.viewer_audio
            {
                audio.mix(&edits.tracks);
            }
            if self.viewer_media.is_some() {
                return;
            }
            if let Some(preview) = &self.preview {
                let volume =
                    if self.preview_muted { 0.0 } else { f32::from(self.viewer_volume) / 100.0 };
                preview.set_volume(volume);
                if let Some(edits) = &self.edits {
                    preview.set_edits(edits.clone());
                }
            }
            return;
        }
        if let (Some(preview), Some(edits)) = (&self.preview, &self.edits) {
            preview.set_edits(edits.clone());
        }
    }

    pub fn can_export(&self) -> bool {
        self.connection == Connection::Ready
            && !self.exporting
            && self
                .edits
                .as_ref()
                .is_some_and(|edits| edits.duration() + 1e-9 >= edit_helpers::MIN_TRIM_SECONDS)
    }

    pub fn export(&mut self) {
        if self.can_export()
            && let (Some(actions), Some(edits)) = (&self.actions, &self.edits)
        {
            self.exporting = actions.send(Action::Export(edits.clone())).is_ok();
            self.notice = if self.exporting {
                None
            } else {
                Some(Notice::error("Could not start the export."))
            };
        }
    }

    /// Registers the save keys with Rune's shortcut service when the controller has not bound
    /// them itself. The controller is authoritative; this is the in-window fallback for a
    /// desktop whose global registration was refused or is not configured yet.
    #[allow(dead_code)]
    fn sync_shortcut(&mut self) -> bool {
        let Some(handle) = self.handle.clone() else { return false };
        // Wait for the controller's first word before registering locally: a restored key
        // must not race the fallback for the same chord.
        let Some(status) = self.desktop.as_ref() else { return false };
        let disabled = status.shortcut_disabled;
        let controller_busy = status.shortcut_pending;
        let controller_active = !status.shortcut_pending
            && status.shortcut_error.is_none()
            && !status.shortcuts.is_empty();
        // The fallback only takes over when the controller reports that the desktop refused
        // its registration. Registering the same chord in both places would double-save.
        let fallback = status.shortcut_error.is_some();
        let desired = if disabled || controller_busy || controller_active || !fallback {
            Vec::new()
        } else {
            self.displayed_shortcuts()
        };
        if self.shortcut_bindings == desired {
            return false;
        }
        for id in self.shortcut_ids.drain(..) {
            let _ = handle.unregister_shortcut(id);
        }
        self.shortcut_bindings = desired.clone();
        self.replay_shortcut_error = None;
        for binding in desired {
            let Ok(shortcut) = binding.trigger.parse::<rune::Shortcut>() else {
                self.replay_shortcut_error =
                    Some(format!("{} is not a valid shortcut", binding.trigger));
                continue;
            };
            let seconds = binding.seconds;
            match handle.register_shortcut(shortcut, move |state: &mut State, _tx| {
                state.save_with_seconds(seconds)
            }) {
                Ok(id) => self.shortcut_ids.push(id),
                Err(error) => self.replay_shortcut_error = Some(error.to_string()),
            }
        }
        true
    }

    /// Where the playhead is, in seconds.
    pub fn playhead(&self) -> f64 {
        if self.view == View::Viewer
            && let Some(player) = &self.viewer_media
        {
            return self.viewer_scrub.unwrap_or_else(|| player.time());
        }
        if self.view == View::Editor
            && (self.preview.is_none() || self.editor.drag_segment.is_some())
        {
            return self.editor.playhead_fallback;
        }
        self.preview.as_ref().map(|preview| preview.position()).unwrap_or(0.0)
    }

    /// Whether the preview is playing.
    pub fn playing(&self) -> bool {
        if self.view == View::Viewer
            && let Some(player) = &self.viewer_media
        {
            return player.is_playing();
        }
        self.preview.as_ref().is_some_and(|preview| preview.playing())
    }

    /// Expires the settings toast, advances the preview and keeps the Audio page's source lists
    /// warm when the event watcher is unavailable.
    pub fn tick(&mut self, clock: f64) -> bool {
        let shortcut_changed = self.sync_shortcut();
        self.refresh_audio_capabilities_if_due();
        let mic_changed = self.poll_mic_level_if_due();
        let hover_changed = self.advance_hover();
        let settings_toast_expired = self.settings_saved_until.is_some_and(|until| clock >= until);
        if settings_toast_expired {
            self.settings_saved_until = None;
        }
        let toast_expired = self.toast_until.is_some_and(|until| clock >= until);
        if toast_expired {
            self.toast_until = None;
            self.toast = None;
        }
        let native_state = self.viewer_media.as_ref().map(|player| player.state());
        let native_changed = native_state != self.viewer_media_state;
        self.viewer_media_state = native_state;
        let native_playing = self.viewer_media.as_ref().is_some_and(|player| player.is_playing());
        let mut controls_changed = false;
        if self.view == View::Viewer && self.viewer_media.is_some() {
            if native_playing {
                if self.viewer_controls_shown {
                    if self.viewer_controls_deadline.is_none() {
                        self.viewer_controls_deadline = Some(clock + VIEWER_CONTROLS_HIDE_AFTER);
                    }
                    if self.viewer_controls_deadline.is_some_and(|deadline| clock >= deadline) {
                        self.viewer_controls_shown = false;
                        self.viewer_controls_deadline = None;
                        controls_changed = true;
                    }
                } else {
                    self.viewer_controls_deadline = None;
                }
            } else {
                if !self.viewer_controls_shown {
                    self.viewer_controls_shown = true;
                    controls_changed = true;
                }
                self.viewer_controls_deadline = None;
            }
        }
        let trim_end = self.viewer_trim_bounds().map(|(_, end)| end).filter(|end| {
            self.viewer_media
                .as_ref()
                .is_some_and(|player| player.is_playing() && player.time() >= *end)
        });
        if let Some(end) = trim_end {
            if let Some(player) = &self.viewer_media {
                player.pause();
                player.seek(end);
            }
            self.viewer_media_state = self.viewer_media.as_ref().map(|player| player.state());
            if self.viewer_audio_active
                && let Some(audio) = &self.viewer_audio
            {
                audio.pause();
                audio.seek(end);
            }
            self.viewer_audio_playing = false;
            self.viewer_scrub = Some(end);
        }
        if self.viewer_media.as_ref().is_some_and(|player| !player.is_seeking())
            && let Some(target) = self.viewer_scrub
            && let Some(player) = &self.viewer_media
            && (player.time() - target).abs() < 0.2
        {
            self.viewer_scrub = None;
        }
        let viewer_audio_changed = self.tick_viewer_audio();
        let timeline_changed = if self.view == View::Viewer {
            let before = self.viewer_timeline.playhead_frame();
            let _ = self.sync_viewer_timeline_current();
            self.viewer_timeline.playhead_frame() != before
        } else {
            false
        };
        let strip_generation = self.viewer_strip.as_ref().map_or(0, Filmstrip::generation);
        let strip_changed = strip_generation != self.viewer_strip_generation;
        self.viewer_strip_generation = strip_generation;
        let editor_strip_generation = self.editor_strip.as_ref().map_or(0, Filmstrip::generation);
        let editor_strip_changed = editor_strip_generation != self.editor_strip_generation;
        self.editor_strip_generation = editor_strip_generation;
        let graphic_pixels_changed = self.poll_graphic_pixels();
        let base = controls_changed
            || graphic_pixels_changed
            || settings_toast_expired
            || toast_expired
            || shortcut_changed
            || mic_changed
            || hover_changed
            || native_changed
            || native_playing
            || viewer_audio_changed
            || timeline_changed
            || strip_changed
            || editor_strip_changed;
        let Some(preview) = &self.preview else { return base };
        let generation = preview.generation();
        if generation == self.preview_generation {
            return base;
        }
        self.preview_generation = generation;
        true
    }

    /// Activates the track mixer once its output stream opens and keeps it in step with Rune's
    /// native video clock. If the mixer stopped, the native player's default audio takes over.
    fn tick_viewer_audio(&mut self) -> bool {
        if self.view != View::Viewer || self.viewer_media.is_none() {
            return false;
        }
        if let Some(error) = self.viewer_audio.as_ref().and_then(ViewerAudio::error) {
            if self.viewer_audio_error.as_deref() != Some(error.as_str()) {
                self.viewer_audio_error = Some(error);
            }
            self.viewer_audio = None;
            self.viewer_audio_active = false;
            self.viewer_audio_playing = false;
            if let Some(player) = &self.viewer_media {
                player.set_volume(f32::from(self.viewer_volume) / 100.0);
                player.set_muted(self.preview_muted);
            }
            return true;
        }
        let mut changed = false;
        if !self.viewer_audio_active && self.viewer_audio.as_ref().is_some_and(ViewerAudio::ready) {
            self.viewer_audio_active = true;
            if let Some(player) = &self.viewer_media {
                player.set_muted(true);
            }
            changed = true;
            let start = self
                .viewer_media
                .as_ref()
                .filter(|player| player.is_playing() && !player.is_seeking())
                .map(|player| player.time());
            if let Some(seconds) = start {
                self.start_viewer_audio_at(seconds);
            }
        }
        if !self.viewer_audio_active {
            return changed;
        }
        let native_playing = self.viewer_media.as_ref().is_some_and(|player| player.is_playing());
        let seeking = self.viewer_media.as_ref().is_some_and(|player| player.is_seeking());
        let native_time = self.viewer_media.as_ref().map(|player| player.time()).unwrap_or(0.0);
        if native_playing && !seeking {
            if !self.viewer_audio_playing {
                self.start_viewer_audio_at(native_time);
                changed = true;
            } else if let Some(position) =
                self.viewer_audio.as_ref().and_then(ViewerAudio::position)
                && (position - native_time).abs() > 0.25
            {
                if let Some(audio) = &self.viewer_audio {
                    audio.seek(native_time);
                }
                changed = true;
            }
        } else if !native_playing && self.viewer_audio_playing {
            self.pause_viewer_audio();
            changed = true;
        }
        changed
    }

    /// Applies one controller update. Returns whether the view needs a new frame.
    pub fn apply(&mut self, update: Update) -> bool {
        match update {
            Update::Connecting => {
                self.connection = Connection::Connecting;
                true
            }
            Update::Connected => {
                self.connection = Connection::Ready;
                self.connection_error = None;
                true
            }
            Update::Offline(message) => {
                self.connection = Connection::Offline;
                self.settings_saving = false;
                self.settings_saved_until = None;
                self.update_checking = false;
                self.exporting = false;
                self.export_progress = None;
                self.viewer_copy_progress = None;
                self.viewer_update_progress = None;
                self.viewer_playback_requested = false;
                self.viewer_save_dialog = false;
                self.connection_error = Some(message);
                self.pending = None;
                self.asked.clear();
                self.last_capabilities_refresh = None;
                self.reset_mic_test();
                true
            }
            Update::AudioWatch { active } => {
                self.audio_watch_active = active;
                false
            }
            Update::Capture(state) => {
                self.capture = Some(state);
                if !matches!(self.pending, Some(Pending::Save)) {
                    self.pending = None;
                }
                if self.running() {
                    // A recording owns the microphone; the test may not keep it open. It also
                    // owns the machine: no hover preview may keep decoding.
                    self.reset_mic_test();
                    self.stop_hover_for_capture();
                }
                true
            }
            Update::Clips(clips) => {
                self.clips = clips;
                self.clips_loaded = true;
                self.reload_drafts();
                if self
                    .hover_clip
                    .as_deref()
                    .is_some_and(|id| !self.clips.iter().any(|clip| clip.clip_id == id))
                {
                    self.stop_hover_preview();
                }
                // A filter whose game disappeared would otherwise leave a stuck empty grid.
                if let GameFilter::Game(game) = &self.library_game_filter
                    && !self
                        .clips
                        .iter()
                        .filter_map(clip_game)
                        .any(|current| current.eq_ignore_ascii_case(game))
                {
                    self.library_game_filter = GameFilter::All;
                }
                self.request_thumbnails();
                if self.open_on_load {
                    self.open_on_load = false;
                    let found = self
                        .selected_clip
                        .as_deref()
                        .is_some_and(|id| self.clips.iter().any(|clip| clip.clip_id == id));
                    if found {
                        if let Some(id) = self.selected_clip.clone() {
                            self.open_viewer(id);
                        }
                    } else {
                        self.notice = Some(Notice::error("That clip is no longer in the library."));
                    }
                }
                true
            }
            Update::Thumbnail { clip_id, path } => {
                if let Some(images) = &self.images {
                    let image = images.file(path, THUMBNAIL_POINTS, 2.0);
                    self.thumbnails.insert(clip_id, image);
                }
                true
            }
            Update::ClipDeleted { clip_id } => {
                self.clips.retain(|clip| clip.clip_id != clip_id);
                self.drafts.retain(|draft| draft.clip_id != clip_id);
                self.thumbnails.remove(&clip_id);
                self.asked.remove(&clip_id);
                if self.selected_clip.as_deref() == Some(clip_id.as_str()) {
                    self.clear_clip();
                    self.view = View::Library;
                }
                self.notice = Some(Notice::deleted_clip(clip_id));
                true
            }
            Update::ClipRestored { clip } => {
                if let Some(existing) =
                    self.clips.iter_mut().find(|current| current.clip_id == clip.clip_id)
                {
                    *existing = clip;
                } else {
                    self.clips.push(clip);
                }
                self.clips_loaded = true;
                self.reload_drafts();
                self.notice = Some(Notice::info("Clip restored"));
                true
            }
            Update::ExportFinished(result) => {
                self.exporting = false;
                self.export_progress = None;
                self.notice = Some(match result {
                    Ok((path, seconds)) => {
                        Notice::info(format!("Exported {path} ({seconds:.1} s)"))
                    }
                    Err(message) => Notice::error(message),
                });
                true
            }
            Update::ExportProgress(progress) => {
                if !self.exporting {
                    return false;
                }
                let progress = if progress.is_finite() { progress.clamp(0.0, 1.0) } else { 0.0 };
                if self.export_progress == Some(progress) {
                    return false;
                }
                self.export_progress = Some(progress);
                true
            }
            Update::ExportProjectFinished(result) => {
                self.exporting = false;
                self.export_progress = None;
                match result {
                    Ok(ExportOutcome::Clip(clip)) => {
                        self.editor.export_open = false;
                        self.export_error = None;
                        self.clips.retain(|existing| existing.clip_id != clip.clip_id);
                        self.clips.push(clip.clone());
                        self.clips_loaded = true;
                        self.request_thumbnails();
                        self.notice =
                            Some(Notice::info(format!("Saved new clip: {}", clip_title(&clip))));
                    }
                    Ok(ExportOutcome::File { path, duration_seconds }) => {
                        self.editor.export_open = false;
                        self.export_error = None;
                        self.notice = Some(Notice::info(format!(
                            "Exported {path} ({duration_seconds:.1} s)"
                        )));
                    }
                    Err(message) => {
                        if message.to_lowercase().contains("cancel") {
                            self.export_error = None;
                            self.notice = Some(Notice::info("Export cancelled"));
                        } else {
                            self.export_error = Some(message.clone());
                            self.notice = Some(Notice::error(message));
                        }
                    }
                }
                true
            }
            Update::ClipCopyProgress(progress) => {
                if self.viewer_copy_progress.is_none() {
                    return false;
                }
                let progress = if progress.is_finite() { progress.clamp(0.0, 1.0) } else { 0.0 };
                if self.viewer_copy_progress == Some(progress) {
                    return false;
                }
                self.viewer_copy_progress = Some(progress);
                true
            }
            Update::ClipCopyFinished { result, toast_until } => {
                self.viewer_copy_progress = None;
                match result {
                    Ok(clip) => {
                        self.clips.retain(|existing| existing.clip_id != clip.clip_id);
                        self.clips.push(clip.clone());
                        self.clips_loaded = true;
                        self.toast =
                            Some(ToastNotice { message: "New clip created".into(), error: false });
                        self.toast_until = toast_until;
                        if self.view == View::Viewer {
                            self.open_viewer(clip.clip_id);
                        } else {
                            self.selected_clip = Some(clip.clip_id);
                        }
                        self.request_thumbnails();
                    }
                    Err(message) => {
                        self.notice = None;
                        self.toast = Some(ToastNotice {
                            message: format!("Could not create the new clip: {message}"),
                            error: true,
                        });
                        self.toast_until = toast_until;
                    }
                }
                true
            }
            Update::ClipUpdateProgress(progress) => {
                if self.viewer_update_progress.is_none() {
                    return false;
                }
                let progress = if progress.is_finite() { progress.clamp(0.0, 1.0) } else { 0.0 };
                if self.viewer_update_progress == Some(progress) {
                    return false;
                }
                self.viewer_update_progress = Some(progress);
                true
            }
            Update::ClipUpdateFinished { result, toast_until } => {
                self.viewer_update_progress = None;
                match result {
                    Ok(clip) => {
                        if let Some(existing) =
                            self.clips.iter_mut().find(|existing| existing.clip_id == clip.clip_id)
                        {
                            *existing = clip.clone();
                        } else {
                            self.clips.push(clip.clone());
                        }
                        self.clips_loaded = true;
                        self.thumbnails.remove(&clip.clip_id);
                        self.asked.remove(&clip.clip_id);
                        self.toast =
                            Some(ToastNotice { message: "Clip updated".into(), error: false });
                        self.toast_until = toast_until;
                        if self.view == View::Viewer {
                            self.open_viewer(clip.clip_id);
                        } else {
                            self.selected_clip = Some(clip.clip_id);
                        }
                        self.request_thumbnails();
                    }
                    Err(message) => {
                        self.notice = None;
                        self.toast = Some(ToastNotice {
                            message: format!("Could not update the clip: {message}"),
                            error: true,
                        });
                        self.toast_until = toast_until;
                    }
                }
                true
            }
            Update::ClipEdits { clip_id, edits } => {
                if self.view != View::Viewer || self.selected_clip.as_deref() != Some(&clip_id) {
                    return false;
                }
                self.edits = Some(edits.clone());
                self.viewer_saved_edits = Some(edits);
                self.persist_edits = false;
                self.viewer_trim_dirty = false;
                self.update_preview_mix();
                let _ = self.sync_viewer_timeline_current();
                true
            }
            Update::Prepared(clip) => {
                if self.view != View::Editor || self.selected_clip.as_deref() != Some(&clip.clip_id)
                {
                    return false;
                }
                let edits = if self.creating_new_draft {
                    let mut base = self
                        .new_draft_base
                        .take()
                        .filter(|edits| edits.clip_id == clip.clip_id)
                        .unwrap_or_else(|| edit_helpers::load(&clip));
                    crate::editor::prepare_loaded_edits(&mut base, clip.duration_seconds);
                    self.creating_new_draft = false;
                    let draft = self.create_draft_record(clip.clip_id.clone(), base);
                    draft.edits
                } else if let Some(draft_id) = self.active_draft_id.clone() {
                    self.pending_draft_edits
                        .take()
                        .filter(|draft| draft.draft_id == draft_id && draft.clip_id == clip.clip_id)
                        .map(|draft| draft.edits)
                        .or_else(|| {
                            self.drafts
                                .iter()
                                .find(|draft| {
                                    draft.draft_id == draft_id && draft.clip_id == clip.clip_id
                                })
                                .map(|draft| draft.edits.clone())
                        })
                        .unwrap_or_else(|| edit_helpers::load(&clip))
                } else {
                    edit_helpers::load(&clip)
                };
                self.editor_loaded(clip, edits);
                true
            }
            Update::ViewerPrepared(clip) => {
                if self.view != View::Viewer || self.selected_clip.as_deref() != Some(&clip.clip_id)
                {
                    return false;
                }
                self.attach_viewer_audio(clip);
                self.update_preview_mix();
                true
            }
            Update::EditorSourcePrepared(clip) => {
                if self.view != View::Editor || !self.editor_wants_source(&clip.clip_id) {
                    return false;
                }
                self.editor_add_source_prepared(clip);
                true
            }
            Update::EditorSourceFailed { clip_id, message } => {
                if self.view != View::Editor || !self.editor_wants_source(&clip_id) {
                    return false;
                }
                if self.editor.pending_external.as_deref() == Some(clip_id.as_str()) {
                    self.editor.pending_external = None;
                }
                self.notice = Some(Notice::error(format!(
                    "Could not prepare source clip {clip_id}: {message}"
                )));
                true
            }
            Update::ViewerPrepareFailed { clip_id, message } => {
                if self.view != View::Viewer || self.selected_clip.as_deref() != Some(&clip_id) {
                    return false;
                }
                self.viewer_audio_error = Some(message);
                self.viewer_playback_requested = false;
                // Track preparation failed; let the native player carry the clip's audio again.
                if let Some(player) = &self.viewer_media {
                    player.set_volume(f32::from(self.viewer_volume) / 100.0);
                    player.set_muted(self.native_viewer_should_mute());
                }
                true
            }
            Update::PrepareFailed { clip_id, message } => {
                if self.view != View::Editor || self.selected_clip.as_deref() != Some(&clip_id) {
                    return false;
                }
                self.creating_new_draft = false;
                self.notice = Some(Notice::error(message));
                true
            }
            Update::Defaults(defaults) => {
                let target = &defaults.capture.target_id;
                if !target.is_empty() && target != "portal" {
                    self.last_screen_target = Some(target.clone());
                }
                self.defaults = Some(defaults);
                self.defaults_error = None;
                self.initialize_audio_mode();
                true
            }
            Update::DefaultsUnavailable(message) => {
                if self.defaults_error.as_ref() == Some(&message) {
                    return false;
                }
                self.defaults = None;
                self.defaults_error = Some(message);
                self.settings_menu = None;
                self.view == View::Settings
            }
            Update::SettingsFinished { toast_until } => {
                self.settings_saving = false;
                self.settings_saved_until = toast_until;
                true
            }
            Update::MicLevel { token, level, reason } => {
                if self.mic_level_request != Some(token) {
                    return false;
                }
                self.mic_level_request = None;
                if !self.mic_test_should_poll() {
                    return false;
                }
                let level = level.min(100);
                let changed = self.mic_level != level || self.mic_level_reason != reason;
                self.mic_level = level;
                self.mic_level_reason = reason;
                changed
            }
            Update::Capabilities(capabilities) => {
                let app_labels: Vec<String> = capabilities
                    .audio_sources
                    .iter()
                    .filter(|source| source.kind == AudioSourceKind::Application)
                    .map(|source| source.label.clone())
                    .collect();
                self.capabilities = Some(capabilities);
                for label in app_labels {
                    if !self
                        .remembered_audio_apps
                        .iter()
                        .any(|known| known.eq_ignore_ascii_case(&label))
                    {
                        self.remembered_audio_apps.push(label);
                    }
                }
                if self.remembered_audio_apps.len() > 12 {
                    let excess = self.remembered_audio_apps.len() - 12;
                    self.remembered_audio_apps.drain(..excess);
                }
                // An event-driven refresh may not have passed through `refresh_capabilities`;
                // counting the reply here keeps the fallback poll from stacking another request
                // immediately after the sources just arrived.
                self.last_capabilities_refresh = Some(Instant::now());
                self.initialize_audio_mode();
                self.sync_all_pc_audio();
                true
            }
            Update::Desktop(status) => {
                self.desktop = Some(status);
                true
            }
            Update::UpdateStatus(status) => {
                self.update_status = Some(status);
                true
            }
            Update::UpdateSettingsSaved(status) => {
                self.update_status = Some(status);
                true
            }
            Update::UpdateChecked(Ok(status)) => {
                self.update_status = Some(status);
                self.update_checking = false;
                true
            }
            Update::UpdateChecked(Err(message)) => {
                self.update_checking = false;
                self.notice = Some(Notice::error(message));
                true
            }
            Update::Library(info) => {
                let root_changed =
                    self.library.as_ref().is_none_or(|library| library.root != info.root);
                if root_changed && self.library.is_some() {
                    self.thumbnails.clear();
                    self.asked.clear();
                    self.clips.clear();
                    self.drafts.clear();
                    self.clips_loaded = false;
                    self.library_scroll.set(0.0);
                    self.stop_hover_for_capture();
                }
                self.library = Some(info);
                if root_changed || self.active_draft_id.is_none() {
                    self.reload_drafts();
                }
                true
            }
            Update::Saved(result) => {
                self.pending = None;
                let title = Path::new(&result.path)
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_else(|| file_name(&result.path));
                self.notice = Some(Notice::saved(
                    result.clip_id,
                    title,
                    result.duration_seconds,
                    &result.path,
                ));
                true
            }
            Update::Notice(message) => {
                self.notice = Some(Notice::info(message));
                true
            }
            Update::Error(message) => {
                self.pending = None;
                // A save asked for while nothing is recording is a no-op, not an error worth a
                // banner: the shortcut and the tray can both fire in that state.
                if !message.to_ascii_lowercase().contains("before saving a replay") {
                    self.notice = Some(Notice::error(message));
                }
                true
            }
        }
    }

    /// Handles a single-window activation request from the controller.
    pub fn activate(&mut self, target: Target) -> bool {
        match target {
            Target::Window => {}
            Target::Clips => self.show(View::Library),
            Target::Settings => self.show(View::Settings),
            Target::Clip(id) => {
                self.clear_clip();
                self.view = View::Library;
                self.selected_clip = Some(id);
                self.open_on_load = true;
                self.send(Action::Refresh, self.pending);
            }
        }
        true
    }

    pub fn status(&self) -> CaptureStatus {
        self.capture.as_ref().map(|state| state.status).unwrap_or(CaptureStatus::Stopped)
    }

    pub fn running(&self) -> bool {
        matches!(
            self.status(),
            CaptureStatus::Starting
                | CaptureStatus::Filling
                | CaptureStatus::Ready
                | CaptureStatus::Recording
                | CaptureStatus::Saving
        )
    }

    pub fn can_start(&self) -> bool {
        // The controller releases a failed engine, so trying again is safe.
        self.connection == Connection::Ready && !self.running() && self.pending.is_none()
    }

    pub fn can_stop(&self) -> bool {
        self.connection == Connection::Ready && self.running() && self.pending.is_none()
    }

    pub fn can_save(&self) -> bool {
        self.connection == Connection::Ready
            && !self.capture_mode().is_session()
            && matches!(self.status(), CaptureStatus::Filling | CaptureStatus::Ready)
            && self.pending.is_none()
    }

    /// The mode of the running capture, else the next session's shared default.
    pub fn capture_mode(&self) -> CaptureMode {
        self.capture_settings()
            .map(|settings| settings.mode)
            .or_else(|| self.defaults.as_ref().map(|defaults| defaults.capture.mode))
            .or_else(|| self.capture.as_ref().map(|state| state.mode))
            .unwrap_or_default()
    }

    pub fn buffer_seconds(&self) -> u32 {
        self.capture.as_ref().map(|state| state.buffer_seconds).unwrap_or(0)
    }

    pub fn available_seconds(&self) -> u32 {
        self.capture.as_ref().map(|state| state.available_seconds_estimate).unwrap_or(0)
    }

    pub fn buffer_fraction(&self) -> f32 {
        let total = self.buffer_seconds();
        if total == 0 {
            return 0.0;
        }
        (self.available_seconds() as f32 / total as f32).clamp(0.0, 1.0)
    }

    pub fn capture_settings(&self) -> Option<&laqtah_contract::CaptureSettings> {
        self.capture.as_ref().and_then(|state| state.settings.as_ref())
    }

    pub fn selected(&self) -> Option<&ClipSummary> {
        let id = self.selected_clip.as_deref()?;
        self.clips.iter().find(|clip| clip.clip_id == id)
    }

    /// Changes the library ordering. The grid and the viewer arrows share this order, so the
    /// scroll returns to the top and the hover preview stops.
    pub fn set_library_sort(&mut self, sort: LibrarySort, tx: &mut rune::Tx) {
        if self.library_sort == sort {
            return;
        }
        self.library_sort = sort;
        self.library_menu = None;
        self.stop_hover_preview();
        self.reset_library_scroll(tx);
    }

    /// Shows only one game's clips, or every game, or clips with no game.
    pub fn set_library_game_filter(&mut self, filter: GameFilter, tx: &mut rune::Tx) {
        if self.library_game_filter == filter {
            return;
        }
        self.library_game_filter = filter;
        self.library_menu = None;
        self.stop_hover_preview();
        self.reset_library_scroll(tx);
    }

    /// Stars or unstars a library clip. The controller's refreshed list is the source of truth.
    pub fn toggle_favorite(&mut self, clip_id: String) {
        if self.connection != Connection::Ready {
            return;
        }
        let favorite =
            self.clips.iter().find(|clip| clip.clip_id == clip_id).map(|clip| !clip.favorite);
        let Some(favorite) = favorite else { return };
        self.send(Action::SetFavorite { clip_id, favorite }, self.pending);
    }

    /// Shows only favorites, or every clip, without changing the sort or game filter.
    pub fn toggle_library_favorites(&mut self, tx: &mut rune::Tx) {
        self.library_favorites = !self.library_favorites;
        self.library_menu = None;
        self.stop_hover_preview();
        self.reset_library_scroll(tx);
    }

    /// Clears the search, game filter and favorites toggle, leaving the sort in place.
    pub fn clear_library_filters(&mut self, tx: &mut rune::Tx) {
        self.library_search = rune::TextEdit::new("");
        self.library_game_filter = GameFilter::All;
        self.library_favorites = false;
        self.library_menu = None;
        self.stop_hover_preview();
        self.reset_library_scroll(tx);
    }

    fn reset_library_scroll(&self, tx: &mut rune::Tx) {
        self.library_scroll.set(0.0);
        tx.scroll_to_y("clip-grid", 0.0);
    }

    /// Distinct games in the library, case-insensitively sorted, without the "No game" bucket.
    pub fn library_games(&self) -> Vec<String> {
        let mut games: Vec<String> = Vec::new();
        for clip in &self.clips {
            let Some(game) = clip_game(clip) else { continue };
            if games.iter().any(|existing| existing.eq_ignore_ascii_case(game)) {
                continue;
            }
            games.push(game.to_owned());
        }
        games.sort_by(|a, b| compare_text(a, b));
        games
    }

    /// Filters and sorts the library. Search matches the title and the game; the game filter and
    /// the favorites toggle then narrow it. Clips are always grouped by local date, newest
    /// section first, and the chosen sort only runs inside each section.
    ///
    /// This is exactly the order the viewer walks, so the date sections and the cards share one
    /// order.
    pub fn visible_clips(&self) -> impl Iterator<Item = &ClipSummary> {
        self.visible_clips_at(unix_now())
    }

    /// The filtered and sorted order for a supplied clock, so date boundaries are testable.
    pub(crate) fn visible_clips_at(&self, now_unix: u64) -> impl Iterator<Item = &ClipSummary> {
        self.clips_in_buckets(now_unix).into_iter().map(|(_, clip)| clip)
    }

    /// The date sections, in viewer order. Empty only when the filters match nothing.
    ///
    /// Today, last week and last month come first; older clips are grouped by calendar month,
    /// newest month first. Clips inside a section keep the selected sort.
    pub fn date_sections(&self) -> Vec<(String, Vec<&ClipSummary>)> {
        self.date_sections_at(unix_now())
    }

    /// The date sections for a supplied clock, so local-midnight and month-rollover boundaries
    /// are testable.
    pub(crate) fn date_sections_at(&self, now_unix: u64) -> Vec<(String, Vec<&ClipSummary>)> {
        Self::sections_from(self.clips_in_buckets(now_unix))
    }

    fn sections_from(clips: Vec<(DateBucket, &ClipSummary)>) -> Vec<(String, Vec<&ClipSummary>)> {
        let mut sections: Vec<(DateBucket, Vec<&ClipSummary>)> = Vec::new();
        for (bucket, clip) in clips {
            match sections.last_mut() {
                Some((current, section)) if *current == bucket => section.push(clip),
                _ => sections.push((bucket, vec![clip])),
            }
        }
        sections.into_iter().map(|(bucket, clips)| (bucket.label(), clips)).collect()
    }

    /// The library grid's date sections, mixing real recordings with standalone drafts.
    pub fn library_sections(&self) -> Vec<(String, Vec<LibraryEntry<'_>>)> {
        self.library_sections_at(unix_now())
    }

    pub(crate) fn library_sections_at(
        &self,
        now_unix: u64,
    ) -> Vec<(String, Vec<LibraryEntry<'_>>)> {
        let today = local_date(now_unix);
        let query = self.library_search.text.trim().to_lowercase();
        let mut entries: Vec<(DateBucket, LibraryEntry<'_>)> = Vec::new();
        for clip in &self.clips {
            if (query.is_empty()
                || clip_title(clip).to_lowercase().contains(&query)
                || clip.game.as_ref().is_some_and(|game| game.to_lowercase().contains(&query)))
                && self.library_game_filter.matches(clip)
                && (!self.library_favorites || clip.favorite)
            {
                entries.push((
                    date_bucket(local_date(clip.created_at_unix), today),
                    LibraryEntry::Clip(clip),
                ));
            }
        }
        if !self.library_favorites {
            for draft in &self.drafts {
                let Some(source) = self.clips.iter().find(|clip| clip.clip_id == draft.clip_id)
                else {
                    continue;
                };
                if !self.library_game_filter.matches(source) {
                    continue;
                }
                if !query.is_empty()
                    && !draft_title(draft).to_lowercase().contains(&query)
                    && !clip_title(source).to_lowercase().contains(&query)
                    && !source
                        .game
                        .as_ref()
                        .is_some_and(|game| game.to_lowercase().contains(&query))
                {
                    continue;
                }
                entries.push((
                    date_bucket(local_date(draft.created_at_unix), today),
                    LibraryEntry::Draft { draft, source },
                ));
            }
        }
        let sort = self.library_sort;
        entries.sort_by(|(a_bucket, a), (b_bucket, b)| {
            a_bucket.order().cmp(&b_bucket.order()).then_with(|| compare_entry_sort(sort, *a, *b))
        });
        let mut sections: Vec<(DateBucket, Vec<LibraryEntry<'_>>)> = Vec::new();
        for (bucket, entry) in entries {
            match sections.last_mut() {
                Some((current, section)) if *current == bucket => section.push(entry),
                _ => sections.push((bucket, vec![entry])),
            }
        }
        sections.into_iter().map(|(bucket, entries)| (bucket.label(), entries)).collect()
    }

    fn clips_in_buckets(&self, now_unix: u64) -> Vec<(DateBucket, &ClipSummary)> {
        let today = local_date(now_unix);
        let query = self.library_search.text.trim().to_lowercase();
        let mut clips: Vec<(DateBucket, &ClipSummary)> = self
            .clips
            .iter()
            .filter(|clip| {
                (query.is_empty()
                    || clip_title(clip).to_lowercase().contains(&query)
                    || clip.game.as_ref().is_some_and(|game| game.to_lowercase().contains(&query)))
                    && self.library_game_filter.matches(clip)
                    && (!self.library_favorites || clip.favorite)
            })
            .map(|clip| (date_bucket(local_date(clip.created_at_unix), today), clip))
            .collect();
        let sort = self.library_sort;
        clips.sort_by(|(a_bucket, a), (b_bucket, b)| {
            a_bucket.order().cmp(&b_bucket.order()).then_with(|| compare_sort(sort, a, b))
        });
        clips
    }

    /// Starts or stops the card's muted hover preview.
    ///
    /// The card calls this only after [`HOVER_PREVIEW_DELAY`], and only one card can own the
    /// preview. A running replay buffer or session recording always wins: no preview starts and
    /// any visible one stops. The decoder is file-only, so it never touches audio or the live
    /// capture.
    pub fn hover_card(&mut self, clip_id: Option<String>) {
        if self.view != View::Library || self.running() {
            self.stop_hover_preview();
            return;
        }
        let Some(clip_id) = clip_id else {
            self.stop_hover_preview();
            return;
        };
        if self.hover_clip.as_deref() == Some(clip_id.as_str()) {
            return;
        }
        self.stop_hover_preview();
        let Some((path, duration_seconds)) = self
            .clips
            .iter()
            .find(|clip| clip.clip_id == clip_id)
            .map(|clip| (clip.path.clone(), clip.duration_seconds))
        else {
            return;
        };
        let frames = self.hover_cache.get_or_start(&clip_id, &path, duration_seconds);
        self.hover_clip = Some(clip_id.clone());
        self.hover_scroll = self.library_scroll.get();
        self.active_hover = Some(ActiveHover::new(clip_id, frames));
    }

    /// Stops showing the hover preview. Decoded frames stay cached for a later hover.
    pub fn stop_hover_preview(&mut self) {
        self.hover_clip = None;
        self.active_hover = None;
        self.hover_scroll = 0.0;
    }

    /// Stops the preview and throws the cached frames away, so capture starts with a clean slate.
    fn stop_hover_for_capture(&mut self) {
        self.stop_hover_preview();
        self.hover_cache.clear();
    }

    /// The current frame of the hover preview, if this card owns the one on screen.
    pub fn hover_pixels(&self, clip_id: &str) -> Option<&Pixels> {
        let hover = self.active_hover.as_ref()?;
        if hover.clip_id != clip_id {
            return None;
        }
        hover.pixels()
    }

    /// Advances the active preview and stops it on a scroll, view change or running capture.
    fn advance_hover(&mut self) -> bool {
        if self.active_hover.is_none() {
            return false;
        }
        if self.view != View::Library
            || self.running()
            || self.library_scroll.get() != self.hover_scroll
        {
            self.stop_hover_preview();
            return true;
        }
        self.active_hover.as_mut().is_some_and(|hover| hover.tick(Instant::now()))
    }

    pub fn viewer_neighbors(&self) -> (Option<&ClipSummary>, Option<&ClipSummary>) {
        self.viewer_neighbors_at(unix_now())
    }

    pub(crate) fn viewer_neighbors_at(
        &self,
        now_unix: u64,
    ) -> (Option<&ClipSummary>, Option<&ClipSummary>) {
        let mut previous = None;
        let mut clips = self.visible_clips_at(now_unix);
        while let Some(clip) = clips.next() {
            if self.selected_clip.as_deref() == Some(clip.clip_id.as_str()) {
                return (previous, clips.next());
            }
            previous = Some(clip);
        }
        (None, None)
    }
}

/// Where an editor export ended up.
#[derive(Debug, Clone)]
pub enum ExportOutcome {
    /// A new library clip was created.
    Clip(ClipSummary),
    /// A file was written to an export folder.
    File { path: String, duration_seconds: f64 },
}

/// One message from the controller bridge.
#[derive(Debug, Clone)]
pub enum Update {
    ClipDeleted {
        clip_id: String,
    },
    ClipRestored {
        clip: ClipSummary,
    },
    Connecting,
    Connected,
    Offline(String),
    /// Whether audio-server events are being watched. When they are not, the Audio page uses the
    /// slow fallback poll.
    AudioWatch {
        active: bool,
    },
    Capture(CaptureState),
    Clips(Vec<ClipSummary>),
    Capabilities(Capabilities),
    /// One microphone test reply. `token` matches it to the request that is still displayed.
    MicLevel {
        token: u64,
        level: u8,
        reason: Option<String>,
    },
    Defaults(RecordingDefaults),
    DefaultsUnavailable(String),
    SettingsFinished {
        toast_until: Option<f64>,
    },
    Desktop(DesktopStatus),
    UpdateStatus(UpdateStatus),
    /// A saved channel/automatic-check change.
    UpdateSettingsSaved(UpdateStatus),
    /// The result of a manual feed check. The error stays inside the Settings row.
    UpdateChecked(Result<UpdateStatus, String>),
    Library(LibraryInfo),
    Saved(SaveResult),
    ClipEdits {
        clip_id: String,
        edits: EditModel,
    },
    Prepared(PreparedClip),
    /// Independent playback tracks for the viewer, with cached waveform peaks.
    ViewerPrepared(PreparedClip),
    /// Prepared media of an extra source clip referenced by the editor timeline.
    EditorSourcePrepared(PreparedClip),
    EditorSourceFailed {
        clip_id: String,
        message: String,
    },
    ViewerPrepareFailed {
        clip_id: String,
        message: String,
    },
    /// A still of a clip, as a path the view loads.
    Thumbnail {
        clip_id: String,
        path: String,
    },
    ExportFinished(Result<(String, f64), String>),
    ExportProgress(f64),
    ExportProjectFinished(Result<ExportOutcome, String>),
    ClipCopyProgress(f64),
    ClipCopyFinished {
        result: Result<ClipSummary, String>,
        toast_until: Option<f64>,
    },
    ClipUpdateProgress(f64),
    ClipUpdateFinished {
        result: Result<ClipSummary, String>,
        toast_until: Option<f64>,
    },
    PrepareFailed {
        clip_id: String,
        message: String,
    },
    Notice(String),
    Error(String),
}

impl Update {
    /// Turns a command reply into the update it carries.
    pub fn from_reply(reply: Reply) -> Option<Self> {
        match reply {
            Reply::Status { state } | Reply::Started { state } => Some(Update::Capture(state)),
            Reply::Clips { clips } => Some(Update::Clips(clips)),
            Reply::Restored { clip } => Some(Update::ClipRestored { clip }),
            Reply::Capabilities { capabilities } => Some(Update::Capabilities(capabilities)),
            Reply::Desktop { status } => Some(Update::Desktop(status)),
            Reply::UpdateStatus { status } => Some(Update::UpdateStatus(status)),
            Reply::Library { root, used_bytes, free_bytes, limit_bytes, trash_retention_days } => {
                Some(Update::Library(LibraryInfo {
                    root,
                    used_bytes,
                    free_bytes,
                    limit_bytes,
                    trash_retention_days,
                }))
            }
            Reply::Saved { result } => Some(Update::Saved(result)),
            Reply::SessionSaved { result } => Some(Update::Saved(result)),
            Reply::ClipEdits { clip_id, edits } => Some(Update::ClipEdits { clip_id, edits }),
            Reply::ClipPrepared { clip } => Some(Update::Prepared(clip)),
            Reply::ClipPlayback { clip } => Some(Update::ViewerPrepared(clip)),
            Reply::Thumbnail { clip_id, path } => Some(Update::Thumbnail { clip_id, path }),
            Reply::Error { message } => Some(Update::Error(message)),
            Reply::Stopped => None,
            _ => None,
        }
    }
}

fn portal_trigger(shortcut: &rune::Shortcut) -> String {
    let accelerator = shortcut.to_string();
    accelerator
        .split('+')
        .map(|part| match part {
            "ctrl" => "CTRL".into(),
            "alt" => "ALT".into(),
            "shift" => "SHIFT".into(),
            "super" => "LOGO".into(),
            "enter" => "Return".into(),
            "pageup" => "Prior".into(),
            "pagedown" => "Next".into(),
            "backspace" => "BackSpace".into(),
            "quote" => "apostrophe".into(),
            "backquote" => "grave".into(),
            key if key.len() > 1 => {
                let (first, rest) = key.split_at(1);
                if matches!(
                    key,
                    "escape"
                        | "tab"
                        | "delete"
                        | "insert"
                        | "home"
                        | "end"
                        | "left"
                        | "right"
                        | "up"
                        | "down"
                ) || (first == "f" && rest.bytes().all(|byte| byte.is_ascii_digit()))
                {
                    format!("{}{rest}", first.to_ascii_uppercase())
                } else {
                    key.to_owned()
                }
            }
            key => key.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("+")
}

/// The trimmed game name, or `None` for the "No game" bucket.
pub fn clip_game(clip: &ClipSummary) -> Option<&str> {
    clip.game.as_deref().map(str::trim).filter(|game| !game.is_empty())
}

/// Case-insensitive text order with a case-sensitive tie-break for deterministic rows.
fn compare_text(a: &str, b: &str) -> Ordering {
    a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b))
}

/// "No game" last, then games A–Z.
fn compare_game_names(a: Option<&str>, b: Option<&str>) -> Ordering {
    a.is_none().cmp(&b.is_none()).then_with(|| match (a, b) {
        (Some(a), Some(b)) => compare_text(a, b),
        _ => Ordering::Equal,
    })
}

/// "No game" last, then games A–Z.
fn compare_game(a: &ClipSummary, b: &ClipSummary) -> Ordering {
    compare_game_names(clip_game(a), clip_game(b))
}

/// Sizes are compared as numbers; a clip whose size is unknown always lands last.
fn compare_size(a: Option<u64>, b: Option<u64>, largest_first: bool) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) if largest_first => b.cmp(&a),
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

/// Equal sort keys keep the order the library listed them in (`sort_by` is stable), so a
/// refresh does not reshuffle cards that share a timestamp or a size.
fn compare_sort(sort: LibrarySort, a: &ClipSummary, b: &ClipSummary) -> Ordering {
    match sort {
        LibrarySort::Newest => b.created_at_unix.cmp(&a.created_at_unix),
        LibrarySort::Oldest => a.created_at_unix.cmp(&b.created_at_unix),
        LibrarySort::Largest => compare_size(a.size_bytes, b.size_bytes, true),
        LibrarySort::Smallest => compare_size(a.size_bytes, b.size_bytes, false),
        LibrarySort::NameAsc => compare_text(&clip_title(a), &clip_title(b)),
        // Inside one date section, "Game" groups by game and reads newest first within it.
        LibrarySort::Game => {
            compare_game(a, b).then_with(|| b.created_at_unix.cmp(&a.created_at_unix))
        }
    }
}

fn compare_entry_sort(sort: LibrarySort, a: LibraryEntry<'_>, b: LibraryEntry<'_>) -> Ordering {
    match sort {
        LibrarySort::Newest => b.created_at_unix().cmp(&a.created_at_unix()),
        LibrarySort::Oldest => a.created_at_unix().cmp(&b.created_at_unix()),
        LibrarySort::Largest => compare_size(a.size_bytes(), b.size_bytes(), true),
        LibrarySort::Smallest => compare_size(a.size_bytes(), b.size_bytes(), false),
        LibrarySort::NameAsc => compare_text(&a.title(), &b.title()),
        // Inside one date section, "Game" groups by game and reads newest first within it.
        LibrarySort::Game => compare_game_names(a.game(), b.game())
            .then_with(|| b.created_at_unix().cmp(&a.created_at_unix())),
    }
}

pub fn draft_title(draft: &EditorDraft) -> String {
    let stamp = i64::try_from(draft.created_at_unix)
        .ok()
        .and_then(|seconds| chrono::DateTime::<chrono::Utc>::from_timestamp(seconds, 0))
        .map(|utc| utc.with_timezone(&chrono::Local).format("%m/%d/%Y %I:%M:%S %p").to_string());
    match stamp {
        Some(stamp) => format!("Draft - {stamp}"),
        None => "Draft".into(),
    }
}

pub fn clip_title(clip: &ClipSummary) -> String {
    clip.title.clone().unwrap_or_else(|| {
        Path::new(&clip.path)
            .file_stem()
            .map_or_else(|| file_name(&clip.path), |stem| stem.to_string_lossy().into_owned())
    })
}

pub fn file_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(path)
        .to_string()
}

pub fn duration_label(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

pub fn relative_time(unix: u64) -> String {
    let now = unix_now();
    let seconds = now.saturating_sub(unix);
    match seconds {
        0..=59 => "just now".to_string(),
        60..=3599 => format!("{} min ago", seconds / 60),
        3600..=86_399 => format!("{} h ago", seconds / 3600),
        _ => format!("{} d ago", seconds / 86_400),
    }
}

pub fn bytes_label(bytes: Option<u64>) -> String {
    match bytes {
        Some(bytes) if bytes >= 1024 * 1024 * 1024 => {
            format!("{:.1} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
        }
        Some(bytes) if bytes >= 1024 * 1024 => {
            format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
        }
        Some(bytes) if bytes >= 1024 => format!("{:.1} KB", bytes as f64 / 1024.0),
        Some(bytes) => format!("{bytes} B"),
        None => "unknown".to_string(),
    }
}
