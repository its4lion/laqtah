//! Two views: the clips of the library and their settings, plus the editor of one clip. The
//! state comes from the background controller over its private socket, the interface never
//! talks to the capture engine itself.

mod assets;
mod clips;
mod editor;
mod keys;
mod notice_actions;
mod notifications;
mod preview;
#[cfg(all(test, target_os = "linux"))]
mod rendering_tests;
mod requests;
mod settings;
// The smoke driver is compiled into every build on purpose: `--smoke` is inert
// without the flag, and the packaged install must be able to run the same
// verification flow as a developer build.
#[path = "../../tests/support/gui_scenario.rs"]
mod smoke;
mod titlebar;
#[cfg(test)]
mod ui_tests;
mod viewer;
mod waveform;

use crate::core::contract::{
    AudioSourceKind, CaptureSettings, CaptureState, CaptureStatus, ClipSummary, Command,
    PreparedClip, Quality,
};
use clips::clips_view;
use editor::editor_view;
use gpui_kit::component::{
    alert::Alert,
    button::{Button, ButtonVariants},
    label::Label,
    scroll::ScrollableElement,
    searchable_list::SearchableVec,
    sidebar::{
        Sidebar, SidebarCollapsible, SidebarFooter, SidebarHeader, SidebarMenu, SidebarMenuItem,
    },
    spinner::Spinner,
    status_bar::StatusBar,
    theme::{Theme, ThemeMode},
    ActiveTheme, Sizable, WindowExt,
};
use gpui_kit::*;
use settings::settings_view;
use std::collections::HashMap;

/// Lets callbacks that receive only the application context reach the interface,
/// for example the buttons of a dialog opened outside of the interface itself.
struct AppRef(WeakEntity<App>);
impl gpui_kit::Global for AppRef {}

/// Which view is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum View {
    /// The clips of the library: thumbnails, filters and the way into the editor.
    Clips,
    /// The recorder's and the library's defaults and the shortcut.
    Settings,
    /// Readonly playback of a saved recording, before entering the editor.
    Viewer,
    /// The editor of one clip.
    Editor,
}

/// The state of the editor of one clip.
struct EditorState {
    pub clip: ClipSummary,
    pub prepared: PreparedClip,
    pub playhead: f64,
    pub playing: bool,
    pub trim_start: f64,
    pub trim_end: f64,
    pub gains: HashMap<u32, f32>,
    pub mutes: HashMap<u32, bool>,
    /// The ducking preset, only sensible while the microphone track is known: which
    /// track carries the mic and whether the preset is engaged.
    pub duck: bool,
    pub mic_stream: Option<u32>,
    player: Option<crate::core::playback::Player>,
    image: Option<std::sync::Arc<RenderImage>>,
    image_time: f64,
    controls: HashMap<u32, Entity<gpui_kit::component::slider::SliderState>>,
    seek_control: Option<Entity<gpui_kit::component::slider::SliderState>>,
    trim_control: Option<Entity<gpui_kit::component::slider::SliderState>>,
    listeners: Vec<Subscription>,
    history: crate::core::edits::History,
    dirty: bool,
    /// Listening controls are transient; they never change the edit/export model.
    volume: f32,
    muted: bool,
    volume_control: Option<Entity<gpui_kit::component::slider::SliderState>>,
}

/// The whole state of the interface.
struct App {
    pub capabilities: Option<crate::core::contract::Capabilities>,
    pub state: Option<CaptureState>,
    pub clips: Vec<ClipSummary>,
    pub view: View,
    pub editor: Option<EditorState>,
    pub message: Option<String>,
    pub error: Option<String>,
    preview_error: Option<String>,
    pub target_id: String,
    pub audio_source_ids: Vec<String>,
    pub audio_mix_first: bool,
    pub quality_index: usize,
    /// The quality the user chose in Settings. When present it wins over the index.
    pub stored_quality: Option<Quality>,
    pub replay_seconds: u32,
    pub bitrate_kbps: u32,
    /// Starts recordings by itself when a game is detected.
    pub auto_record: bool,
    /// The library's byte budget in gigabytes; zero keeps everything.
    pub keep_gb: u32,
    /// The search text of the clips page. It mirrors the input's text.
    pub clip_search: Option<Entity<gpui_kit::component::input::InputState>>,
    /// The game filter of the clips page. `None` until the view rendered once.
    pub game_filter:
        Option<Entity<gpui_kit::component::select::SelectState<SearchableVec<String>>>>,
    /// The date of the clips page: a fixed four-row filter.
    pub date_filter:
        Option<Entity<gpui_kit::component::select::SelectState<SearchableVec<String>>>>,
    /// How the clips are sorted; the third dropdown of the clips page.
    pub sort_filter:
        Option<Entity<gpui_kit::component::select::SelectState<SearchableVec<String>>>>,
    /// Key of the games the current game filter was built from, so it is rebuilt
    /// only when the set changes.
    game_options_key: Option<String>,
    /// How the clips are sorted, as the row of the fixed order in `clips`.
    sorting_filter: usize,
    /// Whether a stored settings file was applied at start.
    settings_loaded: bool,
    pending: std::collections::HashSet<&'static str>,
    job: crate::core::contract::JobStatus,
    ticks: u64,
    desktop: crate::core::contract::DesktopStatus,
    library_root: String,
    thumbnails: HashMap<String, String>,
    thumbnail_done: std::collections::HashSet<String>,
    thumbnail_errors: HashMap<String, String>,
    /// The hover stills of the clips page, cached until the window closes.
    shots: HashMap<String, Vec<String>>,
    /// How the library is filled and what is left, from the last Library reply.
    library_used: Option<u64>,
    library_free: Option<u64>,
    /// The clip id under the mouse on the grid, for the scrubber preview.
    hovered: Option<String>,
    /// Whether the clips page is picking clips for a montage export.
    pub selecting: bool,
    /// Clips that were picked for a montage export.
    pub selected: std::collections::BTreeSet<String>,
    /// From `--open <clip id>` on the command line: the clip to show in the editor as
    /// soon as the library is listed. Accepts an id or a file name.
    pending_open: Option<String>,
    /// The resolved clip id of `pending_open`, waiting for a dispatch with a context.
    queued_open: Option<String>,
    focus: Option<FocusHandle>,
    /// The views the interface visited, for the titlebar's back and forward arrows.
    /// The editor counts like any other view; the arrows move along this trail.
    history: Vec<View>,
    /// The position in the trail the interface currently stands at.
    history_pos: usize,
    /// Notices that are waiting for the next frame.
    pending_notices: Vec<notice_actions::Pending>,
    next_notice_id: u64,
    /// The last value the window title reported, so it changes only when needed.
    title_recording: Option<bool>,
    /// The save the last toast was shown for.
    save_toast: Option<String>,
    settings_snapshot: crate::core::settings::StoredSettings,
    settings_revision: u64,
    edits_worker: Option<std::thread::JoinHandle<anyhow::Result<()>>>,
    clip_revision: u64,
    clip_destination: View,
    gallery_focus: Option<FocusHandle>,
    opened_clip_id: Option<String>,
}

/// Starts the interface.
pub fn run() {
    use crate::core::ui_instance::{Instance, Request, Target};
    let arguments =
        crate::core::args::parse(std::env::args().skip(1).collect()).unwrap_or_default();
    let destination = if let Some(id) = arguments.value("open") {
        Target::Clip(id.to_owned())
    } else if arguments.value("page") == Some("settings") {
        Target::Settings
    } else if arguments.value("page") == Some("clips") {
        Target::Clips
    } else {
        Target::Window
    };
    let instance = match Instance::claim(destination.clone()) {
        Ok(Some(instance)) => std::rc::Rc::new(instance),
        Ok(None) => return,
        Err(error) => {
            eprintln!("Could not open Clip: {error:#}");
            return;
        }
    };
    if let Err(error) = crate::core::lifecycle::ensure_controller() {
        eprintln!("{error:#}");
        return;
    }
    // Keep the process lock until GPUI has released its windows and preview resources.
    let _instance_guard = instance.clone();
    application().with_assets(assets::AppAssets).run(move |cx| {
        init(cx);
        viewer::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        if let Err(error) = open_window(
            WindowOptions {
                // The interface draws its own titlebar; see `titlebar`.
                window_decorations: Some(WindowDecorations::Client),
                // The page layout is built for tiles and a toolbar; below this the grid
                // would overflow instead of reflow.
                window_min_size: Some(Size { width: px(960.0), height: px(600.0) }),
                ..Default::default()
            },
            cx,
            |window, cx| {
                let app = cx.new(|cx| {
                    let mut app = App::new();
                    if destination == Target::Settings {
                        app.view = View::Settings;
                        app.history = vec![View::Settings];
                    }
                    app.focus = Some(cx.focus_handle());
                    app
                });
                let focus = app.read(cx).focus.clone();
                if let Some(focus) = focus {
                    focus.focus(window, cx);
                }
                // Dialog callbacks reach the interface through this handle.
                cx.set_global(AppRef(app.downgrade()));
                window.set_window_title("Clip");
                let window_handle = window.window_handle();
                app.update(cx, |app, cx| {
                    // The page controls (search and the filter dropdowns) exist before the
                    // first frame; `render` only composes them.
                    app.build_page_state(window, cx);
                    app.load_capabilities(cx);
                    app.load_state(cx);
                    app.load_clips(cx);
                    app.request(Command::LibraryRoot, cx);
                    // `--open <clip id>` is resolved against the first Clips reply, the
                    // constructor picked the argument up.
                    cx.spawn(async move |this, cx| loop {
                        cx.background_executor().timer(std::time::Duration::from_millis(33)).await;
                        for request in instance.take_requests() {
                            match request {
                                Request::Quit => {
                                    let _ = this.update(cx, |app, cx| {
                                        app.desktop.quitting = true;
                                        app.close_editor();
                                        cx.quit();
                                    });
                                    return;
                                }
                                Request::Open { destination } => {
                                    let _ = window_handle
                                        .update(cx, |_, window, _| window.activate_window());
                                    let _ = this
                                        .update(cx, |app, cx| app.activate_target(destination, cx));
                                }
                            }
                        }
                        if this.update(cx, |app, cx| app.tick(cx)).is_err() {
                            break;
                        }
                    })
                    .detach();
                });
                app
            },
        ) {
            eprintln!("The window could not be opened: {error:#}");
            cx.quit();
        }
    });
}

/// The value of `--open <clip id>` on this process's command line, when given. The usage
/// promises that the interface opens a clip in the editor at start; the flag accepts an
/// id as well as a file name inside the library.
fn open_on_load_argument() -> Option<String> {
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        if argument == "--open" {
            return arguments.next().filter(|value| !value.trim().is_empty());
        }
    }
    None
}

impl App {
    /// Creates the state from the settings stored on disk, if there was one.
    fn new() -> Self {
        let mut app = Self {
            capabilities: None,
            state: None,
            clips: Vec::new(),
            view: View::Clips,
            editor: None,
            message: None,
            error: None,
            preview_error: None,
            target_id: String::new(),
            audio_source_ids: Vec::new(),
            audio_mix_first: false,
            quality_index: 2,
            stored_quality: None,
            replay_seconds: crate::core::config::DEFAULT_REPLAY_SECONDS,
            bitrate_kbps: crate::core::config::DEFAULT_VIDEO_BITRATE_KBPS,
            auto_record: false,
            keep_gb: 0,
            clip_search: None,
            game_filter: None,
            date_filter: None,
            sort_filter: None,
            game_options_key: None,
            sorting_filter: 0,
            settings_loaded: false,
            selecting: false,
            pending_open: open_on_load_argument(),
            queued_open: None,
            pending: Default::default(),
            job: Default::default(),
            ticks: 0,
            desktop: Default::default(),
            library_root: String::new(),
            thumbnails: Default::default(),
            thumbnail_done: Default::default(),
            thumbnail_errors: Default::default(),
            shots: Default::default(),
            library_used: None,
            library_free: None,
            hovered: None,
            selected: Default::default(),
            focus: None,
            history: vec![View::Clips],
            history_pos: 0,
            pending_notices: Vec::new(),
            next_notice_id: 1,
            title_recording: None,
            save_toast: None,
            settings_snapshot: Default::default(),
            settings_revision: 0,
            edits_worker: None,
            clip_revision: 0,
            clip_destination: View::Editor,
            gallery_focus: None,
            opened_clip_id: None,
        };
        // Determinism for the unit tests: they share this process with the user's real
        // configuration directory, so the stored file only loads in real sessions.
        if std::env::var_os("CLIP_TEST_MODE").is_none() {
            let stored = crate::core::settings::StoredSettings::load().or_else(|| {
                let root = crate::core::storage::config_dir().ok()?;
                let capture =
                    crate::core::storage::read_json::<CaptureSettings>(&root.join("capture.json"))
                        .ok()?;
                Some(crate::core::settings::StoredSettings::from_capture(&capture))
            });
            if let Some(stored) = stored {
                app.apply_stored(&stored);
                app.settings_snapshot = stored;
                app.settings_loaded = true;
            }
        }
        app
    }

    /// Applies the stored defaults. Unknown values fall out of the capabilities later.
    fn apply_stored(&mut self, stored: &crate::core::settings::StoredSettings) {
        self.target_id = stored.target_id.clone();
        self.stored_quality = stored.quality;
        self.replay_seconds = stored.replay_seconds;
        self.bitrate_kbps = stored.video_bitrate_kbps;
        self.audio_source_ids = stored.audio_source_ids.clone();
        self.audio_mix_first = stored.audio_mix_first;
        self.auto_record = stored.auto_record;
        self.keep_gb = stored.keep_gb;
    }

    /// Writes the current defaults to disk, so the next start uses them.
    fn persist_settings(&mut self) -> bool {
        let desired = crate::core::settings::StoredSettings {
            contract_version: 0,
            target_id: self.target_id.clone(),
            quality: self.stored_quality,
            replay_seconds: self.replay_seconds,
            video_bitrate_kbps: self.bitrate_kbps,
            audio_source_ids: self.audio_source_ids.clone(),
            audio_mix_first: self.audio_mix_first,
            auto_record: self.auto_record,
            keep_gb: self.keep_gb,
        };
        self.settings_revision += 1;
        match desired.merge_changes(&self.settings_snapshot) {
            Ok(stored) => {
                self.apply_stored(&stored);
                self.settings_snapshot = stored;
                self.settings_loaded = true;
                true
            }
            Err(error) => {
                self.error = Some(format!("Recording defaults were not saved: {error:#}"));
                false
            }
        }
    }

    fn sync_settings(&mut self, cx: &mut Context<Self>) {
        if !self.pending.insert("settings-sync") {
            return;
        }
        let revision = self.settings_revision;
        let work = cx.background_spawn(async { crate::core::settings::StoredSettings::load() });
        cx.spawn(async move |this, cx| {
            let stored = work.await;
            let _ = this.update(cx, |app, cx| {
                app.pending.remove("settings-sync");
                if app.settings_revision != revision {
                    return;
                }
                if let Some(stored) = stored {
                    if app.settings_snapshot != stored {
                        app.apply_stored(&stored);
                        app.settings_snapshot = stored;
                        app.settings_loaded = true;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn activate_target(
        &mut self,
        destination: crate::core::ui_instance::Target,
        cx: &mut Context<Self>,
    ) {
        use crate::core::ui_instance::Target;
        match destination {
            Target::Window => {}
            Target::Clips => self.show(View::Clips, cx),
            Target::Settings => self.show(View::Settings, cx),
            Target::Clip(id) => {
                self.pending_open = Some(id);
                self.load_clips(cx);
            }
        }
    }

    /// The settings a recorder session starts with. The game name is left to the
    /// background recorder's own detection, never to the user.
    fn settings(&self) -> CaptureSettings {
        let quality = self.stored_quality.or_else(|| {
            self.capabilities
                .as_ref()
                .and_then(|capabilities| capabilities.qualities.get(self.quality_index))
                .copied()
        });
        CaptureSettings {
            target_id: self.target_id.clone(),
            game_name: None,
            audio_source_ids: self.audio_source_ids.clone(),
            audio_mix_first: self.audio_mix_first,
            quality: quality.unwrap_or(Quality { width: 1280, height: 720, fps: 30 }),
            replay_seconds: self.replay_seconds,
            video_bitrate_kbps: self.bitrate_kbps,
            audio_bitrate_kbps: 160,
            restore_portal_session: true,
        }
    }

    /// Whether the recorder is running.
    fn running(&self) -> bool {
        self.state.as_ref().is_some_and(|state| {
            !matches!(state.status, CaptureStatus::Stopped | CaptureStatus::Failed)
        })
    }

    // ── Navigation ────────────────────────────────────────────────────────────────────
    /// Whether the back arrow has a view to return to.
    pub(super) fn can_back(&self) -> bool {
        self.history_pos > 0
    }

    /// Whether the forward arrow has a view to return to.
    pub(super) fn can_forward(&self) -> bool {
        self.history_pos + 1 < self.history.len()
    }

    /// Sidebar navigation: records the visit and disposes the editor when it is left,
    /// exactly like the sidebar always did.
    pub(super) fn show(&mut self, view: View, cx: &mut Context<Self>) {
        if matches!(self.view, View::Editor | View::Viewer) && view != self.view {
            self.close_editor();
        }
        self.push_history(view);
        self.enter(view, cx);
    }

    /// Adds the view to the trail, cutting anything behind the current position.
    /// Reachable without a context, so reply handling can record forced moves.
    pub(super) fn push_history(&mut self, view: View) {
        if self.history.get(self.history_pos) == Some(&view) {
            return;
        }
        self.history.truncate(self.history_pos + 1);
        self.history.push(view);
        self.history_pos = self.history.len() - 1;
    }

    /// Moves one step back on the trail. The editor is not closed on the way: the
    /// arrows return to a paused editor, dropping nothing the user worked on.
    pub(super) fn nav_back(&mut self, cx: &mut Context<Self>) {
        if !self.can_back() {
            return;
        }
        self.history_pos -= 1;
        self.arrive_on_trail(cx);
    }

    /// Moves one step forward on the trail, with the same editor kept open.
    pub(super) fn nav_forward(&mut self, cx: &mut Context<Self>) {
        if !self.can_forward() {
            return;
        }
        self.history_pos += 1;
        self.arrive_on_trail(cx);
    }

    /// Shows the view under the trail position. An editor entry whose clip left
    /// (deleted, or the editor was closed) falls through to the clips page.
    fn arrive_on_trail(&mut self, cx: &mut Context<Self>) {
        let view = self.history[self.history_pos];
        if matches!(view, View::Editor | View::Viewer) && self.editor.is_none() {
            // The entry is stale; nearest reachable page instead of an empty editor.
            let nearest = self.history[..self.history_pos]
                .iter()
                .rev()
                .find(|candidate| !matches!(candidate, View::Editor | View::Viewer))
                .copied()
                .unwrap_or(View::Clips);
            self.history_pos =
                self.history.iter().rposition(|visited| *visited == nearest).unwrap_or(0);
            self.enter(nearest, cx);
            return;
        }
        self.enter(view, cx);
    }

    /// What arriving at a view refreshes. Called on every kind of navigation.
    fn enter(&mut self, view: View, cx: &mut Context<Self>) {
        if matches!(self.view, View::Editor | View::Viewer) && view != self.view && self.editor.is_none() {
            self.close_editor();
        }
        // Leaving the editor: playback stops, since the frames panting along would
        // otherwise repaint while another page is shown. Only explicit navigation
        // (the sidebar, the editor's own back button) also closes the state, inside
        // `show`; the arrows keep it for the way back.
        if matches!(self.view, View::Editor | View::Viewer) && view != self.view {
            if let Some(editor) = &mut self.editor {
                if editor.playing {
                    self.toggle_play(cx);
                }
            }
        }
        self.view = view;
        match view {
            View::Clips => self.load_clips(cx),
            View::Settings => self.load_state(cx),
            View::Editor | View::Viewer => {}
        }
        cx.notify();
    }

    fn load_capabilities(&mut self, cx: &mut Context<Self>) {
        self.request(Command::Capabilities, cx);
    }

    fn load_state(&mut self, cx: &mut Context<Self>) {
        self.request(Command::Status, cx);
    }

    fn load_clips(&mut self, cx: &mut Context<Self>) {
        self.request(Command::ListClips, cx);
    }
}

impl Render for App {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The notices that are waiting go through the window's own overlay, the plugin that
        // gpui_kit::init registered for the window, which paints them above everything else.
        for pending in std::mem::take(&mut self.pending_notices) {
            let id = self.next_notice_id;
            self.next_notice_id += 1;
            let notification = notifications::build(pending.kind, pending.title, pending.body, id);
            window.push_notification(notification, cx);
        }
        self.smoke_render(window, cx);
        let nav = div().id("nav-rail").test_support().child(
            Sidebar::new("navigation")
                .w_56()
                .collapsible(SidebarCollapsible::Icon)
                .collapsed(true)
                .header(
                    SidebarHeader::new().child(
                        // The brand acts as home. The kit header glows on hover for any
                        // content, so the glow must belong to a button that navigates.
                        Button::new("nav-home")
                            .ghost()
                            .w_full()
                            .icon(gpui_kit::assets::IconName::Clapperboard)
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.show(View::Clips, cx);
                            })),
                    ),
                )
                .footer(
                    SidebarFooter::new().child(
                        // Full width so the glyph lands on the icon spine the rail's
                        // menu items share; the footer's own layout hugs the left edge.
                        Button::new("quit-recorder")
                            .ghost()
                            .w_full()
                            .icon(gpui_kit::assets::IconName::Power)
                            .tooltip("Quit Clip — stops recording and closes everything")
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.error = None;
                                app.request(Command::Shutdown, cx);
                            })),
                    ),
                )
                .child(
                    SidebarMenu::new()
                        .child(
                            SidebarMenuItem::new("Clips")
                                .icon(gpui_kit::assets::IconName::Film)
                                .active(self.view == View::Clips)
                                .on_click(cx.listener(|app, _, _, cx| {
                                    app.show(View::Clips, cx);
                                })),
                        )
                        .child(
                            SidebarMenuItem::new("Settings")
                                .icon(gpui_kit::assets::IconName::Settings)
                                .active(self.view == View::Settings)
                                .on_click(cx.listener(|app, _, _, cx| {
                                    app.show(View::Settings, cx);
                                })),
                        ),
                ),
        );

        // What is being captured: the game the session started for, otherwise the desktop.
        let identity = self
            .state
            .as_ref()
            .and_then(|state| state.settings.as_ref())
            .and_then(|settings| settings.game_name.clone())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| "Desktop".to_string());
        let status = if let Some(recorder) = &self.state {
            let label = match recorder.status {
                CaptureStatus::Stopped => "idle",
                CaptureStatus::Filling => "filling",
                CaptureStatus::Ready => "ready",
                CaptureStatus::Saving => "saving",
                CaptureStatus::Starting => "starting",
                CaptureStatus::Failed => "failed",
            };
            let base = format!("{label} · ~{}s available", recorder.available_seconds_estimate);
            if self.running() {
                format!("{base} · {identity}")
            } else {
                base
            }
        } else {
            "Recorder offline".into()
        };

        let content = match self.view {
            View::Clips => clips_view(self, window, cx),
            View::Settings => settings_view(self, window, cx),
            View::Editor => editor_view(self, window, cx),
            View::Viewer => viewer::viewer_view(self, window, cx),
        };

        // "main-panel" carries a test id for the layout tests; the scroll area pid
        // used to share the sidebar's internal "content" id, so it is distinct now.
        let content_area = div().id("main-content").flex_1().min_h_0();
        let content_area = if self.view == View::Viewer {
            content_area.flex().flex_col().p_4().child(content).into_any_element()
        } else {
            content_area.p_4().overflow_y_scrollbar().child(content).into_any_element()
        };
        let mut main = div()
            .id("main-panel")
            .test_support()
            .flex()
            .flex_col()
            .flex_1()
            .h_full()
            .min_w_0()
            .child(content_area);

        if let Some(error) = &self.error {
            main = main.child(Alert::error("error", error.clone()));
        }

        // Any in-flight controller request lights the kit spinner beside the status
        // text, so a slow answer is visible rather than silent.
        let mut status_left = div().flex().items_center().gap_2().child(Label::new(status));
        if !self.pending.is_empty() {
            status_left = status_left.child(Spinner::new().small());
        }
        let mut status_bar = StatusBar::new().left(status_left);
        if let Some(message) = &self.message {
            status_bar = status_bar.right(Label::new(message.clone()));
        }
        let mut root = div()
            .id("clip-window")
            .flex()
            .flex_col()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(titlebar::titlebar_view(self, window, cx))
            // The nav and the main panel are full-height columns in one row: without
            // `items_stretch` the cross axis would center the taller one and clip its top.
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .child(nav)
                    .child(main.child(div().id("status-bar").child(status_bar).test_support())),
            );
        if let Some(focus) = &self.focus {
            root = root.track_focus(focus);
        }
        root = viewer::playback_actions(root, self.view, cx);
        // The window title tells what the recorder is doing at a glance.
        let recording = self.running();
        if self.title_recording != Some(recording) {
            self.title_recording = Some(recording);
            window.set_window_title(if recording { "Clip — recording" } else { "Clip" });
        }
        root.on_key_down(cx.listener(|app, event: &KeyDownEvent, window, cx| {
            if app.view != View::Editor {
                return;
            }
            let control = event.keystroke.modifiers.control || event.keystroke.modifiers.platform;
            match event.keystroke.key.as_str() {
                "space" => {
                    app.toggle_play(cx);
                    cx.stop_propagation();
                }
                "z" if control => {
                    app.undo(event.keystroke.modifiers.shift, window, cx);
                    cx.stop_propagation();
                }
                "y" if control => {
                    app.undo(true, window, cx);
                    cx.stop_propagation();
                }
                _ => {}
            }
        }))
    }
}

/// The name of a source kind.
pub(super) fn kind_label(kind: AudioSourceKind) -> &'static str {
    match kind {
        AudioSourceKind::Input => "microphone",
        AudioSourceKind::DefaultInput => "default input",
        AudioSourceKind::OutputMonitor => "output, recorded as loopback",
        AudioSourceKind::Output => "output",
        AudioSourceKind::DefaultOutput => "default output",
        AudioSourceKind::Application => "application",
        AudioSourceKind::Unknown => "unknown kind",
    }
}
