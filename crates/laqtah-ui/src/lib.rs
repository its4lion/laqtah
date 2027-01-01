//! Laqtah's Rune interface.
//!
//! The library is the whole application front end: the `laqtah` binary parses the command line,
//! then calls [`run`]. The controller client and the Rune view meet in [`bridge`], a single
//! worker thread that turns buttons into typed commands and controller replies back into state.
//! Closing the window drops that thread; recording and the replay buffer keep running.

mod audio_design;
pub mod bridge;
pub mod editor;
mod editor_view;
pub mod filmstrip;
pub mod preview;
pub mod state;
pub mod theme;
pub mod view;
mod viewer_audio;
mod viewer_timeline;

use anyhow::{Context, Result};
use bridge::Bridge;
use laqtah_contract::{
    CaptureSettings, CaptureState, CaptureStatus, ClipSummary, EditorDraft, PreparedClip,
    PreparedTrack,
};
use laqtah_ipc::ui_instance::{Instance, Request, Target};
use laqtah_storage::appearance::{
    AppearanceMode, AppearancePreferences, MotionChoice, PalettePreset, ThemeChoice,
};
use rune::AppSpec;
use state::{Connection, OnboardingStep, Startup, State};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// Opens the interface. `argv` are Rune's own arguments (`--snap`, `--scene`, …) only.
pub fn run(startup: Startup, argv: Vec<String>) -> Result<()> {
    let headless = is_headless(&argv);
    let instance = if headless {
        None
    } else {
        match Instance::claim(startup.destination()) {
            Ok(Some(instance)) => Some(instance),
            // Another window accepted the activation request.
            Ok(None) => return Ok(()),
            Err(error) => return Err(error.context("could not open the Laqtah window")),
        }
    };

    // The window's app id is the installed desktop entry's name, so the compositor shows the
    // Laqtah icon in its title bar and task switcher instead of a generic fallback.
    rune::set_app_id("laqtah");

    let (bridge, actions) = Bridge::channel();
    let state_bridge = bridge.clone();
    let state_startup = startup.clone();
    let app = rune::App::new(AppSpec {
        scenes: SCENES,
        // The editor's frames arrive from the decode thread; the poll asks for a new frame
        // when one landed.
        poll: Some(|state, clock, tx| {
            let changed = state.tick(clock);
            if let Some(deadline) = state.viewer_controls_wake_at()
                && deadline > clock
            {
                tx.wake_at(deadline);
            }
            changed
        }),
        // The image cache decodes the library's stills in the background.
        setup: Some(|state, waker| {
            state.viewer_waker = Some(waker.clone());
            state.images = Some(rune::ImageCache::new(waker));
        }),
        on_key: Some(|state, event, tx| {
            if state.view == state::View::Viewer {
                if state.viewer_save_dialog {
                    if event.key == rune::Key::Escape {
                        state.close_save_trim_dialog();
                        return true;
                    }
                    return false;
                }
                if state.viewer_trim_job_running() {
                    return event.key == rune::Key::Escape;
                }
            }
            if state.view == state::View::Viewer && event.key == rune::Key::Escape {
                state.back_to_library(tx);
                return true;
            }
            if state.view == state::View::Editor {
                if state.editor.export_open {
                    if event.key == rune::Key::Escape && !state.exporting {
                        state.editor_close_export();
                        return true;
                    }
                    return false;
                }
                if state.editor.context_menu.is_some() {
                    if event.key == rune::Key::Escape {
                        state.editor_close_context_menu();
                        return true;
                    }
                    state.editor_close_context_menu();
                }
                if state.editor_text_focused() {
                    return false;
                }
                if event.is_command('z') {
                    if event.mods.shift {
                        state.redo();
                    } else {
                        state.undo();
                    }
                    return true;
                }
                if event.is_command('y') {
                    state.redo();
                    return true;
                }
                if event.is_command('=') || event.is_command('+') {
                    state.editor_timeline_zoom_by(tx, 1.25);
                    return true;
                }
                if event.is_command('-') {
                    state.editor_timeline_zoom_by(tx, 0.8);
                    return true;
                }
                if event.is_command('0') {
                    state.editor_timeline_fit(tx);
                    return true;
                }
                let nudge_step = if event.mods.shift { 0.002 } else { 0.01 };
                let nudge = match &event.key {
                    rune::Key::Left => Some((-nudge_step, 0.0)),
                    rune::Key::Right => Some((nudge_step, 0.0)),
                    rune::Key::Up => Some((0.0, -nudge_step)),
                    rune::Key::Down => Some((0.0, nudge_step)),
                    _ => None,
                };
                if let Some((dx, dy)) = nudge
                    && state.editor_nudge_selection(dx, dy)
                {
                    return true;
                }
                if matches!(&event.key, rune::Key::Text(key) if key == "0")
                    && state.editor_reset_selected_transform()
                {
                    return true;
                }
                match &event.key {
                    rune::Key::Text(key) if key == " " => state.toggle_play(),
                    rune::Key::Text(key) if key.eq_ignore_ascii_case("s") => state.editor_split(),
                    rune::Key::Text(key) if key.eq_ignore_ascii_case("t") => {
                        state.editor_add_text_default()
                    }
                    rune::Key::Left => state.editor_seek(state.playhead() - 1.0),
                    rune::Key::Right => state.editor_seek(state.playhead() + 1.0),
                    rune::Key::Delete | rune::Key::Backspace => state.editor_delete_selection(),
                    rune::Key::Escape => {
                        if state.editor.selection != crate::editor::EditorSelection::None {
                            state.editor_clear_selection();
                        } else {
                            state.back_to_library(tx);
                        }
                    }
                    _ => return false,
                }
                return true;
            }
            if state.view != state::View::Viewer || state.viewer_media.is_none() {
                return false;
            }
            match &event.key {
                rune::Key::Text(key) if key == " " => state.toggle_play(),
                rune::Key::Text(key) if key.eq_ignore_ascii_case("m") => {
                    state.toggle_preview_mute()
                }
                rune::Key::Left => state.seek(state.playhead() - 5.0),
                rune::Key::Right => state.seek(state.playhead() + 5.0),
                _ => return false,
            }
            true
        }),
        min_size: Some(view::MIN_WINDOW),
        ..AppSpec::new("Laqtah", (1180.0, 760.0), State::default, view::view)
    })
    .args(argv)
    // The window keeps the system's frame: its title bar, its borders and its resize grips.
    // The app's own strip sits under the title bar and carries the recording controls.
    .window_options(window_options())
    .titlebar(rune::Titlebar::new(view::TITLEBAR_HEIGHT))
    // Keep the process alive when the window closes: the save key and the controller bridge
    // live here, and the tray or a second launch reopens the window.
    .keep_running();

    let handle = app.handle();
    let init_handle = handle.clone();
    let show_onboarding =
        !headless && !laqtah_storage::onboarding::OnboardingRecord::load().completed;
    let app = app.init(move || {
        let mut state = State::new(state_bridge, state_startup, Some(init_handle));
        state.persist_edits = !headless;
        if !headless {
            state.load_appearance();
            state.load_editor_layout();
            if show_onboarding {
                state.begin_onboarding();
            }
        }
        state
    });
    if !headless {
        bridge.start(handle.clone(), actions);
    }

    let stop = Arc::new(AtomicBool::new(false));
    let mut control = None;
    if let Some(instance) = instance {
        let handle = handle.clone();
        let stop = stop.clone();
        control = Some(
            std::thread::Builder::new()
                .name("window-control".into())
                .spawn(move || control_window(instance, handle, stop))
                .context("could not start the window control thread")?,
        );
    }

    let result = app.try_run();
    stop.store(true, Ordering::SeqCst);
    if let Some(control) = control {
        let _ = control.join();
    }
    result.map_err(|error| anyhow::anyhow!(error))
}

/// The window's own decorations: the system's frame, borders and resize grips on every
/// platform.
fn window_options() -> rune::WindowOptions {
    // Linux keeps the app's own title bar: no compositor frame, so the window buttons and the
    // resize grips are drawn by the view.
    let mut options = rune::WindowOptions::default();
    options.borderless = cfg!(target_os = "linux");
    options
}

/// True for the Rune tooling flags that render without a window. Those runs must not claim the
/// single-window lock or start a recorder just to draw a screenshot.
fn is_headless(argv: &[String]) -> bool {
    let flag = |name: &str| argv.iter().any(|argument| argument == name);
    if flag("--snap")
        || flag("--tree")
        || flag("--html")
        || flag("--video")
        || flag("--strip")
        || flag("--list-scenes")
        || flag("--list-windows")
        || flag("--first-pixels")
        || flag("--desktop")
    {
        return true;
    }
    // A native script or trace drives a real window instead of the offscreen renderer.
    !flag("--native")
        && (flag("--script")
            || flag("--trace")
            || flag("--frames")
            || flag("--duration")
            || flag("--out"))
}

/// Single-window activation: the controller, tray and notifications all reach the same lock.
/// `Quit` asks Rune to shut down; the instance stays held until the event loop has returned.
fn control_window(instance: Instance, handle: rune::AppHandle<State>, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::SeqCst) {
        for request in instance.take_requests() {
            match request {
                Request::Open { destination } => {
                    handle.open();
                    handle.update(move |state, tx| {
                        if state.viewer_fullscreen && !matches!(destination, Target::Window) {
                            state.toggle_viewer_fullscreen(tx);
                        }
                        state.activate(destination);
                    });
                }
                Request::Quit => handle.quit(),
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(33));
    }
}

// ------------------------------------------------------------------ snapshots

type Scene = (&'static str, fn(&mut State));

const SCENES: &[Scene] = &[
    ("library", |s| *s = sample_library()),
    ("library-drafts", |s| {
        *s = sample_library();
        s.drafts = sample_drafts(&s.clips);
    }),
    ("library-filtered", |s| {
        *s = sample_library();
        s.library_sort = state::LibrarySort::Oldest;
        s.library_game_filter = state::GameFilter::Game("A Short Hike".into());
        s.library_favorites = true;
    }),
    ("library-date-groups", |s| {
        *s = sample_library();
        let now = state::unix_now();
        let template = s.clips[0].clone();
        // Today, last week, last month and two older calendar months, independent of the
        // clock time the snapshot runs at.
        s.clips = [0, 2, 15, 45, 75]
            .into_iter()
            .enumerate()
            .map(|(index, days_ago)| {
                let mut clip = template.clone();
                clip.clip_id = format!("date-{index}");
                clip.title = Some(format!("Date group sample {index}"));
                clip.created_at_unix = now.saturating_sub(days_ago * 86_400);
                clip.favorite = index % 2 == 0;
                clip
            })
            .collect();
    }),
    ("editor", |s| *s = sample_editor()),
    ("editor-text", |s| {
        *s = sample_editor();
        s.editor.tab = editor::EditorTab::Text;
    }),
    ("editor-graphics", |s| {
        *s = sample_editor();
        s.editor.tab = editor::EditorTab::Graphics;
    }),
    ("editor-captions", |s| {
        *s = sample_editor();
        s.editor.tab = editor::EditorTab::Captions;
    }),
    ("editor-audio", |s| {
        *s = sample_editor();
        if let Some(edits) = &mut s.edits
            && let Some(track) = edits.tracks.first_mut()
        {
            track.muted = true;
        }
        s.editor.selection = editor::EditorSelection::Segment(0);
        s.editor.inspector_tab = editor::InspectorTab::Audio;
    }),
    ("editor-audio-detached", |s| {
        *s = sample_editor();
        let streams: Vec<u32> = s
            .prepared
            .as_ref()
            .map(|clip| clip.tracks.iter().map(|track| track.stream_index).collect())
            .unwrap_or_default();
        if let Some(edits) = &mut s.edits {
            let mut cursor = 0.0;
            let mut clips = Vec::new();
            for (span_index, span) in edits.spans().iter().enumerate() {
                cursor += span.gap_before.max(0.0);
                let start = cursor;
                cursor += span.length();
                if span.is_freeze() {
                    continue;
                }
                for &stream_index in &streams {
                    clips.push(laqtah_contract::AudioClip::new(
                        format!("audio-sample-{span_index}-{stream_index}"),
                        span.source,
                        stream_index,
                        start,
                        span.start,
                        span.end,
                        span.speed,
                        span.reverse,
                    ));
                }
            }
            edits.audio_detached = true;
            edits.audio_clips = clips;
            if let Some(track) = edits.tracks.iter_mut().find(|track| track.stream_index == 2) {
                track.muted = true;
            }
            if let Some(clip) =
                edits.audio_clips.iter_mut().find(|clip| clip.stream_index == 2 && clip.start > 1.0)
            {
                clip.start += 1.2;
                clip.end += 1.2;
            }
        }
        let selected = s
            .edits
            .as_ref()
            .and_then(|edits| edits.audio_clips.iter().find(|clip| clip.stream_index == 2))
            .map(|clip| clip.id.clone());
        if let Some(id) = selected {
            s.editor.selection = editor::EditorSelection::AudioClip(id);
            s.editor.inspector_tab = editor::InspectorTab::Audio;
        }
    }),
    ("editor-gap", |s| {
        *s = sample_editor();
        if let Some(edits) = &mut s.edits {
            if edits.segments.len() > 1 {
                edits.segments[1].gap_before = 6.0;
            }
            edits.sync_trim_bounds();
            s.editor.timeline_view = edits.duration().max(0.1);
            s.editor.playhead_fallback = (edits.segments[0].length() + 2.0).min(edits.duration());
        }
        s.editor.selection = crate::editor::EditorSelection::Gap(1);
        s.editor.text_edit = rune::TextEdit::new("");
    }),
    ("viewer", |s| *s = sample_viewer()),
    ("viewer-audio-menu", |s| {
        *s = sample_viewer();
        if let Some(clip) = s.clips.first().cloned() {
            let prepared = sample_prepared(&clip);
            let mut edits = laqtah_media::edits::initial(&prepared);
            edits.tracks[0].muted = true;
            let clip_id = clip.clip_id.clone();
            s.apply(state::Update::ClipEdits { clip_id, edits });
            s.viewer_audio_menu = true;
        }
    }),
    ("viewer-trim", |s| {
        *s = sample_viewer();
        if let Some(clip) = s.clips.first().cloned() {
            let prepared = sample_prepared(&clip);
            s.edits = Some(laqtah_media::edits::initial(&prepared));
            s.prepared = Some(prepared);
            s.viewer_trim_dirty = true;
        }
    }),
    ("settings", |s| *s = sample_settings()),
    ("settings-updates", |s| {
        *s = sample_settings();
        s.settings_section = state::SettingsSection::Environment;
        s.update_notes_open = true;
    }),
    ("settings-audio", |s| *s = sample_settings()),
    ("settings-audio-all", |s| {
        *s = sample_settings();
        s.audio_mode = state::AudioMode::AllPcAudio;
    }),
    ("settings-audio-separate", |s| {
        *s = sample_settings();
        s.audio_mode = state::AudioMode::Separate;
        s.audio_sources_expanded = true;
    }),
    ("settings-saved", |s| {
        *s = sample_settings();
        s.apply(state::Update::SettingsFinished { toast_until: Some(3.0) });
    }),
    ("recording-menu", |s| {
        *s = sample_settings();
        s.view = state::View::Library;
        s.clips = sample_clips();
        s.recording_menu_open = true;
    }),
    ("quality-menu", |s| {
        *s = sample_settings();
        s.view = state::View::Library;
        s.clips = sample_clips();
        s.quality_menu_open = true;
    }),
    ("settings-recording", |s| {
        *s = sample_settings();
        s.settings_section = state::SettingsSection::Recording;
    }),
    ("settings-recording-session", |s| {
        *s = sample_settings();
        s.settings_section = state::SettingsSection::Recording;
        if let Some(defaults) = &mut s.defaults {
            defaults.capture.mode = laqtah_contract::CaptureMode::Session;
        }
    }),
    ("settings-desktop", |s| {
        *s = sample_settings();
        s.settings_section = state::SettingsSection::Desktop;
    }),
    ("onboarding-welcome", |s| *s = sample_onboarding(OnboardingStep::Welcome)),
    ("onboarding-setup", |s| *s = sample_onboarding(OnboardingStep::Setup)),
    ("onboarding-try", |s| *s = sample_onboarding(OnboardingStep::Try)),
    ("onboarding-done", |s| *s = sample_onboarding(OnboardingStep::Done)),
    ("settings-appearance-system", |s| {
        *s = sample_appearance(
            state::View::Settings,
            AppearanceMode::System,
            ThemeChoice::OpenCode,
            PalettePreset::Ember,
        );
    }),
    ("settings-appearance-light", |s| {
        *s = sample_appearance(
            state::View::Settings,
            AppearanceMode::Light,
            ThemeChoice::OpenCode,
            PalettePreset::Ember,
        );
    }),
    ("settings-appearance-dark", |s| {
        *s = sample_appearance(
            state::View::Settings,
            AppearanceMode::Dark,
            ThemeChoice::OpenCode,
            PalettePreset::Ember,
        );
    }),
    ("settings-theme-neutral", |s| {
        *s = sample_appearance(
            state::View::Settings,
            AppearanceMode::Dark,
            ThemeChoice::Neutral,
            PalettePreset::Ember,
        );
    }),
    ("settings-theme-neutral-light", |s| {
        *s = sample_appearance(
            state::View::Settings,
            AppearanceMode::Light,
            ThemeChoice::Neutral,
            PalettePreset::Ember,
        );
    }),
    ("settings-theme-palette", |s| {
        *s = sample_appearance(
            state::View::Settings,
            AppearanceMode::Dark,
            ThemeChoice::Palette,
            PalettePreset::Ocean,
        );
    }),
    ("settings-theme-palette-light", |s| {
        *s = sample_appearance(
            state::View::Settings,
            AppearanceMode::Light,
            ThemeChoice::Palette,
            PalettePreset::Ocean,
        );
    }),
    ("library-appearance-system", |s| {
        *s = sample_appearance(
            state::View::Library,
            AppearanceMode::System,
            ThemeChoice::OpenCode,
            PalettePreset::Ember,
        );
    }),
    ("library-appearance-light", |s| {
        *s = sample_appearance(
            state::View::Library,
            AppearanceMode::Light,
            ThemeChoice::OpenCode,
            PalettePreset::Ember,
        );
    }),
    ("library-appearance-dark", |s| {
        *s = sample_appearance(
            state::View::Library,
            AppearanceMode::Dark,
            ThemeChoice::OpenCode,
            PalettePreset::Ember,
        );
    }),
    ("library-theme-neutral", |s| {
        *s = sample_appearance(
            state::View::Library,
            AppearanceMode::Dark,
            ThemeChoice::Neutral,
            PalettePreset::Ember,
        );
    }),
    ("library-theme-neutral-light", |s| {
        *s = sample_appearance(
            state::View::Library,
            AppearanceMode::Light,
            ThemeChoice::Neutral,
            PalettePreset::Ember,
        );
    }),
    ("library-theme-palette", |s| {
        *s = sample_appearance(
            state::View::Library,
            AppearanceMode::Dark,
            ThemeChoice::Palette,
            PalettePreset::Ocean,
        );
    }),
    ("library-theme-palette-light", |s| {
        *s = sample_appearance(
            state::View::Library,
            AppearanceMode::Light,
            ThemeChoice::Palette,
            PalettePreset::Ocean,
        );
    }),
    ("recording-game-window", |s| {
        *s = sample_settings();
        s.view = state::View::Library;
        s.clips = sample_clips();
        s.recording_menu_open = true;
        if let Some(defaults) = &mut s.defaults {
            defaults.capture.target_id = "portal".into();
        }
    }),
    ("recording", |s| *s = sample_recording()),
    ("saved", |s| *s = sample_saved()),
    ("offline", |s| *s = sample_offline()),
    ("offline-library", |s| {
        *s = sample_library();
        s.apply(state::Update::Offline("Recorder unavailable".into()));
    }),
];

fn sample_empty_library() -> State {
    let mut state = State::default();
    state.connection = Connection::Ready;
    state.capture = Some(capture(CaptureStatus::Stopped));
    state.desktop = Some(desktop());
    state.library = Some(library());
    state.clips_loaded = true;
    state
}

fn sample_library() -> State {
    let mut state = sample_empty_library();
    state.clips = sample_clips();
    state
}

fn sample_drafts(clips: &[ClipSummary]) -> Vec<EditorDraft> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    clips
        .iter()
        .take(2)
        .enumerate()
        .map(|(index, clip)| {
            let prepared = sample_prepared(clip);
            let mut edits = laqtah_media::edits::initial(&prepared);
            edits.trim_end = (clip.duration_seconds * 0.72).max(0.1);
            edits.version = 2;
            EditorDraft {
                draft_id: format!("sample-draft-{index}"),
                clip_id: clip.clip_id.clone(),
                created_at_unix: now.saturating_sub(2_400 + index as u64 * 1_200),
                updated_at_unix: now.saturating_sub(600 + index as u64 * 600),
                edits,
            }
        })
        .collect()
}

fn sample_onboarding(step: OnboardingStep) -> State {
    let mut state = sample_empty_library();
    let sample = sample_settings();
    state.capabilities = sample.capabilities;
    state.defaults = sample.defaults;
    state.onboarding = Some(step);
    state.view = state::View::Library;
    if step == OnboardingStep::Try {
        state.capture = Some(capture(CaptureStatus::Ready));
    }
    state
}

fn sample_editor() -> State {
    let mut state = sample_library();
    state.view = state::View::Editor;
    if let Some(clip) = state.clips.first() {
        let prepared = sample_prepared(clip);
        let duration = prepared.duration_seconds;
        let mut edits = laqtah_media::edits::initial(&prepared);
        edits.segments = vec![
            laqtah_contract::EditSegment::new(0.0, (duration * 0.55).min(duration)),
            laqtah_contract::EditSegment::new((duration * 0.60).min(duration), duration),
        ];
        edits.sync_trim_bounds();
        let total = edits.duration();
        edits.texts = vec![laqtah_contract::TextOverlay {
            id: "sample-text".into(),
            text: "GG WP".into(),
            start: (total * 0.12).min(total * 0.4),
            end: (total * 0.12 + 3.0).min(total),
            layer: 0,
            x: 0.5,
            y: 0.72,
            size: 0.09,
            color: "#ff7a45".into(),
            font: laqtah_contract::TextFont::Sans,
            weight: 700,
            outline: true,
            opacity: 1.0,
            keyframes: Vec::new(),
        }];
        state.selected_clip = Some(clip.clip_id.clone());
        state.editor.selection = crate::editor::EditorSelection::Text("sample-text".into());
        state.editor.text_edit = rune::TextEdit::new("GG WP");
        state.editor.playhead_fallback = 6.0;
        state.edits = Some(edits);
        state.prepared = Some(prepared);
    }
    state
}

fn sample_prepared(clip: &ClipSummary) -> PreparedClip {
    let tracks = [(1, "Game"), (2, "Microphone")]
        .into_iter()
        .map(|(stream_index, label)| {
            let count = 640;
            let mut mins = Vec::with_capacity(count);
            let mut maxs = Vec::with_capacity(count);
            let mut rms = Vec::with_capacity(count);
            for index in 0..count {
                let position = index as f32;
                let carrier = (position * 0.31 + stream_index as f32 * 0.7).sin().abs();
                let phrase =
                    0.35 + 0.65 * (position * 0.085 + stream_index as f32 * 0.4).sin().abs();
                let ceiling = if stream_index == 1 { 0.58 } else { 0.36 };
                let peak = (0.008 + ceiling * carrier.powf(1.5) * phrase).clamp(0.0, 0.95);
                let upper = (peak
                    * (0.78 + 0.22 * (position * 0.23 + stream_index as f32 * 0.6).sin().abs()))
                .min(0.98);
                let lower = (peak
                    * (0.78
                        + 0.22 * (position * 0.17 + 1.4 + stream_index as f32 * 0.4).sin().abs()))
                .min(0.98);
                maxs.push(upper);
                mins.push(-lower);
                let inner = 0.42 + 0.35 * (position * 0.53 + stream_index as f32 * 0.9).sin().abs();
                rms.push((peak * inner).min(upper.max(lower)));
            }
            PreparedTrack {
                stream_index,
                label: label.into(),
                audio_path: String::new(),
                duration_seconds: clip.duration_seconds,
                min: mins,
                max: maxs,
                rms,
            }
        })
        .collect();
    PreparedClip {
        clip_id: clip.clip_id.clone(),
        path: clip.path.clone(),
        duration_seconds: clip.duration_seconds,
        width: clip.width,
        height: clip.height,
        tracks,
    }
}

fn sample_viewer() -> State {
    let mut state = sample_library();
    state.selected_clip = state.clips.first().map(|clip| clip.clip_id.clone());
    state.view = state::View::Viewer;
    state
}

fn sample_settings() -> State {
    let mut state = sample_empty_library();
    state.view = state::View::Settings;
    // The snap scene opens on the audio controls so the per-source rows are inspectable.
    state.settings_section = state::SettingsSection::Audio;
    // Show the add-source drawer in the two-pane design, and keep every available source in
    // the headless tree for interaction tests.
    state.audio_sources_expanded = true;
    // The sample selection is the two default devices, which is exactly "all desktop".
    state.audio_mode = state::AudioMode::AllPcAudio;
    state.capabilities = Some(capabilities());
    state.defaults = Some(laqtah_contract::RecordingDefaults {
        capture: capture(CaptureStatus::Stopped).settings.unwrap_or_default(),
        auto_record: false,
        save_seconds: Some(30),
    });
    // The snapshot shows the live meter without starting a test capture.
    state.mic_level = 42;
    state.update_status = Some(laqtah_contract::UpdateStatus {
        version: env!("CARGO_PKG_VERSION").into(),
        release_notes: "### Recording\n\n- Replay buffer and full-session recording.\n- Separate audio tracks with per-source gain.\n\n### Library and editor\n\n- Date-grouped library with search and favorites.\n- Non-destructive trim and mix export."
            .into(),
        channel: laqtah_contract::UpdateChannel::Stable,
        enabled: true,
        last_check_unix: Some(state::unix_now().saturating_sub(3_600)),
        skipped_version: None,
        available: None,
        error: None,
    });
    state
}

fn sample_appearance(
    view: state::View,
    appearance: AppearanceMode,
    theme: ThemeChoice,
    palette: PalettePreset,
) -> State {
    let mut state = if view == state::View::Settings {
        let mut settings = sample_settings();
        settings.settings_section = state::SettingsSection::Appearance;
        settings
    } else {
        sample_library()
    };
    state.appearance =
        AppearancePreferences { appearance, theme, palette, motion: MotionChoice::System };
    state
}

fn sample_recording() -> State {
    let mut state = sample_empty_library();
    state.capture = Some(capture(CaptureStatus::Ready));
    state
}

#[cfg(test)]
fn session_capture(status: CaptureStatus) -> CaptureState {
    let mut state = capture(status);
    state.mode = laqtah_contract::CaptureMode::Session;
    if let Some(settings) = state.settings.as_mut() {
        settings.mode = laqtah_contract::CaptureMode::Session;
    }
    state
}

fn sample_saved() -> State {
    let mut state = sample_recording();
    state.clips = sample_clips();
    state.clips_loaded = true;
    if let Some(state_capture) = state.capture.as_mut() {
        state_capture.last_saved = state.clips.first().cloned();
    }
    if let Some(clip) = state.clips.first() {
        state.notice = Some(state::Notice::saved(
            clip.clip_id.clone(),
            "Laqtah 2026-11-11 21-14".into(),
            clip.duration_seconds,
            &clip.path,
        ));
    }
    state
}

fn sample_offline() -> State {
    let mut state = State::default();
    state.connection = Connection::Offline;
    state.connection_error = Some(
        "could not reach the Laqtah controller at /run/user/1000/laqtah/controller.sock".into(),
    );
    state
}

fn capture(status: CaptureStatus) -> CaptureState {
    CaptureState {
        status,
        mode: laqtah_contract::CaptureMode::Replay,
        settings: Some(CaptureSettings {
            target_id: "DP-2".into(),
            game_name: Some("A Short Hike".into()),
            audio_source_ids: vec!["default-output".into(), "default-input".into()],
            mode: laqtah_contract::CaptureMode::Replay,
            audio_mix_first: false,
            audio_volumes: vec![
                laqtah_contract::AudioVolume { id: "default-output".into(), percent: 100 },
                laqtah_contract::AudioVolume { id: "default-input".into(), percent: 85 },
            ],
            mic_mono: false,
            quality: laqtah_contract::Quality { width: 1920, height: 1080, fps: 60 },
            codec: laqtah_contract::VideoCodec::H264,
            encoder: laqtah_contract::VideoEncoder::Gpu,
            replay_seconds: 300,
            replay_storage: laqtah_contract::ReplayStorage::Auto,
            video_bitrate_kbps: 12_000,
            audio_bitrate_kbps: 160,
            restore_portal_session: true,
        }),
        buffer_seconds: 300,
        available_seconds_estimate: match status {
            CaptureStatus::Ready => 300,
            CaptureStatus::Starting
            | CaptureStatus::Filling
            | CaptureStatus::Recording
            | CaptureStatus::Saving => 94,
            CaptureStatus::Stopped | CaptureStatus::Failed => 0,
        },
        started_at_unix: None,
        last_saved: None,
        error: None,
        detected_game: Some("A Short Hike".into()),
    }
}

fn sample_home() -> std::path::PathBuf {
    std::env::temp_dir().join("laqtah-ui-tests").join("Videos").join("Laqtah")
}

fn sample_clips() -> Vec<ClipSummary> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    [
        ("Laqtah 2026-11-11 21-14", 48.0, true, now.saturating_sub(1_800)),
        ("Laqtah 2026-11-11 20-58", 96.0, false, now.saturating_sub(4_200)),
        ("Laqtah 2026-11-10 23-41", 31.0, false, now.saturating_sub(92_000)),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (name, duration_seconds, favorite, created_at_unix))| ClipSummary {
        clip_id: format!("sample-{index}"),
        path: sample_home()
            .join("A Short Hike")
            .join(format!("{name}.mp4"))
            .to_string_lossy()
            .into_owned(),
        title: None,
        created_at_unix,
        size_bytes: Some([49_800_000, 112_900_000, 35_400_000][index]),
        duration_seconds,
        width: 1920,
        height: 1080,
        fps: 60,
        audio_labels: vec!["Game".into(), "Microphone".into(), "Mix".into()],
        game: Some("A Short Hike".into()),
        favorite,
    })
    .collect()
}

fn desktop() -> laqtah_contract::DesktopStatus {
    laqtah_contract::DesktopStatus {
        shortcut_disabled: false,
        shortcut_error: None,
        shortcut_pending: false,
        shortcuts: vec![laqtah_contract::SaveShortcut::new("Super+F10", None)],
        tray: true,
        notifications: true,
        notification_error: None,
        save_sound: true,
        autostart: false,
        autostart_error: None,
        quitting: false,
    }
}

#[cfg(test)]
fn desktop_with_extra_keys() -> laqtah_contract::DesktopStatus {
    let mut status = desktop();
    status.set_shortcuts(vec![
        laqtah_contract::SaveShortcut::new("Super+F10", None),
        laqtah_contract::SaveShortcut::new("CTRL+SHIFT+F9", Some(30)),
        laqtah_contract::SaveShortcut::new("CTRL+SHIFT+F10", Some(60)),
    ]);
    status
}

fn capabilities() -> laqtah_contract::Capabilities {
    laqtah_contract::Capabilities {
        contract_version: laqtah_contract::CONTRACT_VERSION,
        engine: "gpu-screen-recorder".into(),
        engine_version: "5.2.4".into(),
        capture_targets: vec![
            laqtah_contract::CaptureTarget {
                id: "DP-2".into(),
                label: "DisplayPort 2".into(),
                kind: laqtah_contract::CaptureTargetKind::Monitor,
                native_width: Some(1920),
                native_height: Some(1080),
            },
            laqtah_contract::CaptureTarget {
                id: "portal".into(),
                label: "Desktop picker".into(),
                kind: laqtah_contract::CaptureTargetKind::Portal,
                native_width: None,
                native_height: None,
            },
        ],
        qualities: vec![
            laqtah_contract::Quality { width: 640, height: 360, fps: 30 },
            laqtah_contract::Quality { width: 1280, height: 720, fps: 30 },
            laqtah_contract::Quality { width: 1280, height: 720, fps: 60 },
            laqtah_contract::Quality { width: 1920, height: 1080, fps: 24 },
            laqtah_contract::Quality { width: 1920, height: 1080, fps: 30 },
            laqtah_contract::Quality { width: 1920, height: 1080, fps: 60 },
            laqtah_contract::Quality { width: 1920, height: 1080, fps: 120 },
            laqtah_contract::Quality { width: 1920, height: 1080, fps: 144 },
            laqtah_contract::Quality { width: 2560, height: 1440, fps: 30 },
            laqtah_contract::Quality { width: 2560, height: 1440, fps: 60 },
            laqtah_contract::Quality { width: 2560, height: 1440, fps: 120 },
            laqtah_contract::Quality { width: 3840, height: 2160, fps: 30 },
            laqtah_contract::Quality { width: 3840, height: 2160, fps: 60 },
        ],
        video_bitrate_options: vec![
            3000, 5000, 7000, 10000, 15000, 20000, 25000, 30000, 50000, 100000,
        ],
        replay_seconds_options: vec![60, 120, 300, 600],
        supports_replay: true,
        supports_session_recording: true,
        memory: Some(laqtah_contract::MemoryInfo {
            total_mb: 16_384,
            available_mb: 8192,
            disk_free_mb: 200_000,
            disk_replay_supported: true,
        }),
        audio_sources: vec![
            laqtah_contract::AudioSource {
                id: "default-output".into(),
                label: "System output".into(),
                kind: laqtah_contract::AudioSourceKind::DefaultOutput,
            },
            laqtah_contract::AudioSource {
                id: "default-input".into(),
                label: "Microphone".into(),
                kind: laqtah_contract::AudioSourceKind::DefaultInput,
            },
            laqtah_contract::AudioSource {
                id: "speakers".into(),
                label: "Speakers".into(),
                kind: laqtah_contract::AudioSourceKind::OutputMonitor,
            },
            laqtah_contract::AudioSource {
                id: "game-bus".into(),
                label: "Game audio bus".into(),
                kind: laqtah_contract::AudioSourceKind::OutputMonitor,
            },
            laqtah_contract::AudioSource {
                id: "usb-mic".into(),
                label: "USB microphone".into(),
                kind: laqtah_contract::AudioSourceKind::Input,
            },
            laqtah_contract::AudioSource {
                id: "firefox".into(),
                label: "Firefox".into(),
                kind: laqtah_contract::AudioSourceKind::Application,
            },
            laqtah_contract::AudioSource {
                id: "music".into(),
                label: "Music player".into(),
                kind: laqtah_contract::AudioSourceKind::Application,
            },
            laqtah_contract::AudioSource {
                id: "discord".into(),
                label: "Discord".into(),
                kind: laqtah_contract::AudioSourceKind::Application,
            },
        ],
        ..Default::default()
    }
}

fn library() -> state::LibraryInfo {
    state::LibraryInfo {
        root: sample_home().to_string_lossy().into_owned(),
        used_bytes: Some(9_800_000_000),
        free_bytes: Some(214_000_000_000),
        limit_bytes: Some(0),
        trash_retention_days: laqtah_contract::DEFAULT_TRASH_RETENTION_DAYS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::Action;
    use rune::{Env, Runtime};

    thread_local! {
        static MOTION_SEEN: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    }

    /// Records the reduced-motion value the view sees after it has applied the user's choice.
    fn observing_view(s: &State, cx: &mut rune::Cx<State>) -> rune::El {
        let element = view::view(s, cx);
        MOTION_SEEN.with(|seen| seen.set(Some(cx.is_reduced_motion())));
        element
    }

    fn connected(status: CaptureStatus) -> (State, std::sync::mpsc::Receiver<Action>) {
        // The window's app id is the installed desktop entry's name, so the compositor shows the
        // Laqtah icon in its title bar and task switcher instead of a generic fallback.
        rune::set_app_id("laqtah");

        let (bridge, actions) = Bridge::channel();
        let mut state = State::new(bridge, Startup::default(), None);
        state.connection = Connection::Ready;
        state.capture = Some(capture(status));
        state.desktop = Some(desktop());
        state.library = Some(library());
        (state, actions)
    }

    fn update_status() -> laqtah_contract::UpdateStatus {
        laqtah_contract::UpdateStatus {
            version: env!("CARGO_PKG_VERSION").into(),
            release_notes: "### Recording\n\n- Added **replay** buffering.".into(),
            channel: laqtah_contract::UpdateChannel::Stable,
            enabled: true,
            last_check_unix: Some(1_700_000_000),
            skipped_version: None,
            available: Some(laqtah_contract::UpdateInfo {
                version: "0.2.0".into(),
                url: "https://example.com/laqtah-0.2.0".into(),
                notes: "A newer build".into(),
                notes_url: "https://example.com/laqtah/notes".into(),
                changes: Vec::new(),
            }),
            error: None,
        }
    }

    #[test]
    fn a_failed_recorder_can_be_started_again() {
        let (state, _actions) = connected(CaptureStatus::Failed);
        assert!(state.can_start());
    }

    #[test]
    fn headless_tooling_never_claims_the_window() {
        assert!(is_headless(&["--list-scenes".into()]));
        assert!(is_headless(&["--script".into(), "run.json".into()]));
        assert!(!is_headless(&["--script".into(), "run.json".into(), "--native".into()]));
        assert!(!is_headless(&[]));
    }

    #[test]
    fn first_launch_opens_onboarding_and_skip_persists_once() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        state.begin_onboarding();
        assert_eq!(state.onboarding, Some(OnboardingStep::Welcome));

        let mut calls = 0;
        let mut skipped = None;
        state.finish_onboarding_with(true, |skip| {
            calls += 1;
            skipped = Some(skip);
            Ok(())
        });
        assert_eq!(calls, 1);
        assert_eq!(skipped, Some(true));
        assert_eq!(state.onboarding, None);
        assert_eq!(state.view, state::View::Library);
    }

    #[test]
    fn finishing_the_last_step_persists_completion_and_returns_to_the_library() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        state.begin_onboarding();
        state.advance_onboarding();
        assert_eq!(state.onboarding, Some(OnboardingStep::Setup));
        state.advance_onboarding();
        assert_eq!(state.onboarding, Some(OnboardingStep::Try));
        state.advance_onboarding();
        assert_eq!(state.onboarding, Some(OnboardingStep::Done));
        state.back_onboarding();
        assert_eq!(state.onboarding, Some(OnboardingStep::Try));

        let mut completed = None;
        state.finish_onboarding_with(false, |skip| {
            completed = Some(skip);
            Ok(())
        });
        assert_eq!(completed, Some(false));
        assert_eq!(state.onboarding, None);
        assert_eq!(state.view, state::View::Library);
    }

    #[test]
    fn settings_can_reopen_the_onboarding_flow() {
        let mut state = sample_settings();
        state.settings_section = state::SettingsSection::Environment;
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("settings-run-onboarding").is_some());
        click(&mut rt, "settings-run-onboarding");
        assert_eq!(rt.state.onboarding, Some(OnboardingStep::Welcome));
        assert!(rt.find("onboarding-welcome").is_some());
        assert!(rt.find("settings-run-onboarding").is_none());
    }

    #[test]
    fn every_onboarding_step_renders_with_its_own_controls() {
        for (step, key) in [
            (OnboardingStep::Welcome, "onboarding-welcome"),
            (OnboardingStep::Setup, "onboarding-setup"),
            (OnboardingStep::Try, "onboarding-try"),
            (OnboardingStep::Done, "onboarding-done"),
        ] {
            let mut rt = Runtime::new(
                sample_onboarding(step),
                view::view,
                (1180.0, 760.0),
                Env::new(true, 1.0),
            );
            rt.frame(0.0);
            assert!(rt.find(key).is_some(), "{step:?} renders its body");
            assert!(rt.find("onboarding-skip").is_some(), "{step:?} can be skipped");
            assert!(rt.find("onboarding-next").is_some(), "{step:?} can continue");
        }
    }

    #[test]
    fn try_step_offers_a_save_only_when_the_buffer_has_history() {
        let (mut state, actions) = connected(CaptureStatus::Ready);
        state.defaults = sample_settings().defaults;
        state.begin_onboarding();
        state.onboarding = Some(OnboardingStep::Try);
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("onboarding-buffer-ready").is_some());
        assert!(rt.find("onboarding-buffer-wait").is_none());
        click(&mut rt, "onboarding-test-save");
        assert_eq!(actions.try_recv(), Ok(Action::Save(Some(30))));

        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        state.begin_onboarding();
        state.onboarding = Some(OnboardingStep::Try);
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("onboarding-buffer-wait").is_some());
        assert!(rt.find("onboarding-test-save").is_none(), "no empty test save is offered");
    }

    fn click(rt: &mut Runtime<State>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("{key} is not on screen"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..5 {
            rt.frame(1.0 / 60.0);
        }
    }

    /// Presses one segment of a fitted `SegmentedControl` by its screen rectangle.
    fn pick_segment(rt: &mut Runtime<State>, key: &str, index: usize, segments: usize) {
        let ([x, y, width, height], _) =
            rt.presented(key).unwrap_or_else(|| panic!("{key} is not on screen"));
        let x = x + width * (index as f32 + 0.5) / segments as f32;
        let y = y + height / 2.0;
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..5 {
            rt.frame(1.0 / 60.0);
        }
    }

    #[test]
    fn startup_opens_the_library_and_can_start_recording_from_its_toolbar() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.defaults = sample_settings().defaults;
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 2.0));
        rt.frame(0.0);
        assert_eq!(rt.state.view, state::View::Library);
        click(&mut rt, "bar-recording-menu");
        click(&mut rt, "quick-start");
        assert_eq!(actions.try_recv(), Ok(Action::Start));
        assert_eq!(rt.state.pending, Some(state::Pending::Start));
    }

    #[test]
    fn save_button_queues_a_save_only_with_a_filled_buffer() {
        let (state, actions) = connected(CaptureStatus::Ready);
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 2.0));
        rt.frame(0.0);
        click(&mut rt, "bar-recording-menu");
        click(&mut rt, "quick-save");
        assert_eq!(actions.try_recv(), Ok(Action::Save(None)));

        let (state, actions) = connected(CaptureStatus::Stopped);
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 2.0));
        rt.frame(0.0);
        click(&mut rt, "bar-recording-menu");
        assert!(rt.find("quick-save").is_none());
        assert!(actions.try_recv().is_err());
    }

    #[test]
    fn save_uses_the_persisted_clip_length_and_the_menu_changes_it() {
        let (mut state, actions) = connected(CaptureStatus::Ready);
        state.defaults = sample_settings().defaults;
        assert_eq!(state.save_length_seconds(), Some(30));
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 2.0));
        rt.frame(0.0);
        click(&mut rt, "bar-recording-menu");
        assert!(rt.find("save-length-trigger").is_some());
        click(&mut rt, "quick-save");
        assert_eq!(actions.try_recv(), Ok(Action::Save(Some(30))));
        assert_eq!(rt.state.pending, Some(state::Pending::Save));

        rt.state.apply(state::Update::SettingsFinished { toast_until: None });
        click(&mut rt, "save-length-trigger");
        click(&mut rt, "option3");
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::SaveSeconds(Some(120))))
        );
        assert!(actions.try_recv().is_err(), "one choice sends exactly one change");
    }

    #[test]
    fn opening_the_library_refreshes_the_clip_list() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Settings;
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 2.0));
        rt.frame(0.0);
        let (x, y) = rt.find("nav-library").unwrap();
        rt.pointer_down(x, y);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.view, state::View::Library);
        assert_eq!(actions.try_recv(), Ok(Action::Refresh));
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert!(actions.try_recv().is_err(), "release must not queue a second refresh");
    }

    #[test]
    fn the_sidebar_has_no_editor_button() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        state.clips = sample_clips();
        state.clips_loaded = true;
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("nav-library").is_some());
        assert!(rt.find("nav-settings").is_some());
        assert!(rt.find("nav-editor").is_none(), "the editor opens from the viewer");

        rt.state.view = state::View::Editor;
        rt.invalidate();
        rt.frame(1.0 / 60.0);
        assert!(rt.find("nav-editor").is_none());
        assert!(rt.find("nav-library").is_none(), "the editor is a focused full-window page");
        assert!(rt.find("editor-header").is_some());
        rt.state.view = state::View::Library;
    }

    #[test]
    fn a_ready_status_turns_into_a_saved_clip_notice() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        assert!(!state.can_save());
        state.apply(state::Update::Capture(capture(CaptureStatus::Ready)));
        assert!(state.can_save());
        let clip = sample_clips().remove(0);
        state.apply(state::Update::Saved(laqtah_contract::SaveResult {
            request_id: "test".into(),
            clip_id: clip.clip_id.clone(),
            path: clip.path.clone(),
            duration_seconds: clip.duration_seconds,
            requested_at_unix: 1,
            completed_at_unix: 2,
            audio_track_count: 3,
        }));
        assert!(state.notice.as_ref().is_some_and(|notice| !notice.error));
        let notice = state.notice.as_ref().unwrap();
        assert!(notice.message.contains("Saved"));
        assert!(notice.message.contains("Laqtah 2026-11-11 21-14"));
        assert!(notice.message.contains("0:48"));
        assert_eq!(notice.actions.len(), 2);
    }

    #[test]
    fn recording_menu_shows_the_game_and_the_session_elapsed_time() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        let mut state = connected(CaptureStatus::Ready).0;
        let capture = state.capture.as_mut().unwrap();
        capture.started_at_unix = Some(now.saturating_sub(754));
        assert!(view::session_line(capture).starts_with("A Short Hike · 12:"));
        assert!(
            view::session_line(capture).ends_with("12:34")
                || view::session_line(capture).ends_with("12:35")
        );
        let mut recording = capture.clone();

        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 2.0));
        rt.frame(0.0);
        click(&mut rt, "bar-recording-menu");
        assert!(rt.find("recording-session-line").is_some());

        recording.settings.as_mut().unwrap().game_name = None;
        recording.detected_game = None;
        assert!(view::session_line(&recording).starts_with("No game detected · "));
    }

    #[test]
    fn a_saved_notice_offers_show_in_library_and_open_folder() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.clips = sample_clips();
        state.clips_loaded = true;
        let clip = state.clips[0].clone();
        state.notice = Some(state::Notice::saved(
            clip.clip_id.clone(),
            "Laqtah 2026-11-11 21-14".into(),
            clip.duration_seconds,
            &clip.path,
        ));
        assert!(state.notice.as_ref().unwrap().message.contains("0:48"));
        let mut rt = Runtime::new(state, view::view, view::MIN_WINDOW, Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("notice-show-clip").is_some());
        assert!(rt.find("notice-open-folder").is_some());
        click(&mut rt, "notice-show-clip");
        assert_eq!(rt.state.view, state::View::Viewer);
        assert_eq!(
            actions.try_recv(),
            Ok(Action::LoadClipEdits("sample-0".into())),
            "the action loads the saved clip's trim edits for the viewer"
        );

        let (mut state, actions) = connected(CaptureStatus::Stopped);
        let missing = sample_home().join("Game").join("Missing.mp4");
        state.notice = Some(state::Notice::saved(
            "outside".into(),
            "Missing clip".into(),
            12.0,
            &missing.to_string_lossy(),
        ));
        let mut rt = Runtime::new(state, view::view, view::MIN_WINDOW, Env::new(true, 1.0));
        rt.frame(0.0);
        click(&mut rt, "notice-open-folder");
        assert_eq!(actions.try_recv(), Ok(Action::OpenFolder(sample_home().join("Game"))));
    }

    #[test]
    fn saving_settings_shows_one_toast_that_expires_without_a_banner() {
        let mut state = sample_settings();
        state.apply(state::Update::SettingsFinished { toast_until: Some(3.0) });
        assert!(state.notice.is_none());
        let mut rt = Runtime::new(state, view::view, view::MIN_WINDOW, Env::new(true, 1.0));
        rt.poll = Some(|state, clock, _tx| state.tick(clock));
        rt.frame(0.0);
        assert!(rt.find("settings-saved-toast").is_some());
        for _ in 0..7 {
            rt.frame(0.5);
        }
        assert!(rt.state.settings_saved_until.is_none());
        assert!(rt.find("settings-saved-toast").is_none());
    }

    #[test]
    fn sidebar_storage_opens_the_limit_picker_and_queues_the_selected_value() {
        let (state, actions) = connected(CaptureStatus::Ready);
        let mut rt = Runtime::new(state, view::view, view::MIN_WINDOW, Env::new(true, 1.0));
        rt.frame(0.0);
        click(&mut rt, "library-storage-indicator");
        assert_eq!(actions.try_recv(), Ok(Action::ReadSettings));
        assert_eq!(rt.state.settings_section, state::SettingsSection::Library);
        click(&mut rt, "storage-limit-trigger");
        click(&mut rt, "option2");
        assert_eq!(actions.try_recv(), Ok(Action::SetStorageLimit(10)));
        assert_eq!(rt.state.library.unwrap().limit_bytes, Some(0));
    }

    #[test]
    fn trash_retention_sits_alongside_storage_limit_and_sends_the_chosen_days() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Library;
        let mut rt = Runtime::new(state, view::view, view::MIN_WINDOW, Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("storage-limit-trigger").is_some());
        assert!(rt.find("trash-retention-trigger").is_some());
        click(&mut rt, "trash-retention-trigger");
        click(&mut rt, "option2");
        assert_eq!(actions.try_recv(), Ok(Action::SetTrashRetentionDays(3)));
        assert!(actions.try_recv().is_err(), "one choice sends one retention change");
        assert_eq!(
            rt.state.library.as_ref().unwrap().trash_retention_days,
            7,
            "the controller's library reply is the source of truth"
        );
    }

    #[test]
    fn settings_search_finds_controls_across_sections() {
        let mut rt =
            Runtime::new(sample_settings(), view::view, view::MIN_WINDOW, Env::new(true, 1.0));
        rt.frame(0.0);
        click(&mut rt, "settings-search");
        rt.paste("HOTKEY");
        rt.frame(1.0 / 60.0);
        assert!(rt.find("settings-recording-result").is_none());
        click(&mut rt, "settings-desktop-result");
        assert_eq!(rt.state.settings_section, state::SettingsSection::Desktop);
        assert!(rt.state.settings_search.text.is_empty());
        assert!(rt.find("configure-save-key").is_some());
    }

    #[test]
    fn settings_search_finds_the_appearance_controls() {
        let mut rt =
            Runtime::new(sample_settings(), view::view, view::MIN_WINDOW, Env::new(true, 1.0));
        rt.frame(0.0);
        click(&mut rt, "settings-search");
        rt.paste("reduced motion");
        rt.frame(1.0 / 60.0);
        assert!(rt.find("settings-appearance-result").is_some());
        click(&mut rt, "settings-appearance-result");
        assert_eq!(rt.state.settings_section, state::SettingsSection::Appearance);
        assert!(rt.find("settings-motion-choice").is_some());
    }

    #[test]
    fn appearance_settings_apply_mode_theme_palette_and_motion() {
        let mut state = sample_settings();
        state.settings_section = state::SettingsSection::Appearance;
        state.persist_appearance = false;
        let mut rt = Runtime::new(state, view::view, (1180.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);

        pick_segment(&mut rt, "settings-appearance-mode", 1, 3);
        assert_eq!(rt.state.appearance.appearance, AppearanceMode::Light);
        assert!(!rt.state.effective_dark(true), "Light ignores the system's dark mode");
        assert!(rt.find("settings-theme-choice").is_some());
        assert!(rt.find("settings-palette-preset").is_none(), "presets stay hidden");

        pick_segment(&mut rt, "settings-theme-choice", 2, 3);
        assert_eq!(rt.state.appearance.theme, ThemeChoice::Palette);
        assert!(rt.find("settings-palette-preset").is_some(), "Palette shows its presets");

        pick_segment(&mut rt, "settings-palette-preset", 1, 3);
        assert_eq!(rt.state.appearance.palette, PalettePreset::Ocean);

        pick_segment(&mut rt, "settings-motion-choice", 2, 3);
        assert_eq!(rt.state.appearance.motion, MotionChoice::Reduced);
        assert!(rt.state.effective_reduced_motion(false));

        pick_segment(&mut rt, "settings-theme-choice", 1, 3);
        assert_eq!(rt.state.appearance.theme, ThemeChoice::Neutral);
        assert!(rt.find("settings-palette-preset").is_none(), "presets hide again");
    }

    #[test]
    fn appearance_setters_keep_light_and_dark_in_step() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        state.set_appearance(AppearanceMode::Dark);
        assert!(state.effective_dark(false));
        state.set_appearance(AppearanceMode::Light);
        assert!(!state.effective_dark(true));
        state.set_appearance(AppearanceMode::System);
        assert!(state.effective_dark(true));
        assert!(!state.effective_dark(false));
        state.set_motion(MotionChoice::Reduced);
        assert!(state.effective_reduced_motion(false));
        state.set_motion(MotionChoice::Full);
        assert!(!state.effective_reduced_motion(true));
    }

    #[test]
    fn the_page_and_fullscreen_player_use_the_chosen_scheme() {
        for (mode, system_dark) in [
            (AppearanceMode::System, true),
            (AppearanceMode::System, false),
            (AppearanceMode::Light, true),
            (AppearanceMode::Dark, false),
        ] {
            let mut state = sample_viewer();
            state.viewer_fullscreen = true;
            state.appearance.appearance = mode;
            let dark = mode.dark(system_dark);
            let assets = crate::theme::assets(&state.appearance, dark);
            let mut rt =
                Runtime::new(state, view::view, (1180.0, 760.0), Env::new(system_dark, 1.0));
            rt.frame(0.0);
            let elements = rt.elements();
            let root = elements.iter().find(|element| element.key.as_deref() == Some("app-root"));
            assert_eq!(root.unwrap().fill, assets.page.bg, "{mode:?} page");
            let player =
                elements.iter().find(|element| element.key.as_deref() == Some("fullscreen-player"));
            assert_eq!(player.unwrap().fill, assets.page.bg, "{mode:?} fullscreen");
        }
    }

    #[test]
    fn motion_choice_is_applied_before_the_view_builds() {
        for (choice, system_reduced, expected) in [
            (MotionChoice::System, true, true),
            (MotionChoice::System, false, false),
            (MotionChoice::Full, true, false),
            (MotionChoice::Reduced, false, true),
        ] {
            let mut state = sample_settings();
            state.appearance.motion = choice;
            let mut rt = Runtime::new(state, observing_view, view::MIN_WINDOW, Env::new(true, 1.0));
            rt.set_system_reduced_motion(system_reduced);
            rt.frame(0.0);
            assert_eq!(
                MOTION_SEEN.with(|seen| seen.get()),
                Some(expected),
                "{choice:?} with system {system_reduced}"
            );
        }
    }

    #[test]
    fn reduced_motion_disables_the_library_hover_preview() {
        let mut state = sample_library();
        state.appearance.motion = MotionChoice::Reduced;
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let (x, y) = rt.find("clip-card-sample-0").unwrap();
        rt.pointer_move(x, y);
        rt.frame(1.0);
        assert!(rt.state.hover_clip.is_none(), "no moving preview starts under Reduced");
        assert!(rt.find("clip-picture-sample-0").is_some(), "the still stays");
    }

    #[test]
    fn settings_routes_save_key_actions_to_the_controller() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Settings;
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 2.0));
        rt.frame(0.0);
        assert!(rt.find("configure-save-key").is_none());
        click(&mut rt, "settings-desktop-nav");
        assert!(rt.find("configure-save-key").is_some(), "the desktop editor is offered");
        assert!(rt.find("disable-save-key").is_some(), "the key can be cleared");
        click(&mut rt, "disable-save-key");
        assert_eq!(actions.try_recv(), Ok(Action::DisableShortcut));
    }

    #[test]
    fn the_desktop_page_toggles_the_save_sound() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Desktop;
        state.desktop = Some(desktop());
        let mut rt = Runtime::new(state, view::view, (1180.0, 900.0), Env::new(true, 2.0));
        rt.frame(0.0);
        assert!(rt.find("settings-save-sound").is_some());
        click(&mut rt, "settings-save-sound");
        assert_eq!(actions.try_recv(), Ok(Action::SetSaveSound(false)));
        assert!(actions.try_recv().is_err(), "one switch flip sends one command");
    }

    #[test]
    fn the_desktop_page_toggles_start_at_login_and_shows_its_error() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Desktop;
        state.desktop = Some(desktop());
        let mut rt = Runtime::new(state, view::view, (1180.0, 900.0), Env::new(true, 2.0));
        rt.frame(0.0);
        assert!(rt.find("settings-startup").is_some());
        assert!(rt.find("settings-autostart").is_some());
        click(&mut rt, "settings-autostart");
        assert_eq!(actions.try_recv(), Ok(Action::SetAutostart(true)));
        assert!(actions.try_recv().is_err(), "one switch flip sends one command");

        let mut failed = desktop();
        failed.autostart_error =
            Some("Start at login could not be changed: permission denied".into());
        rt.state.desktop = Some(failed);
        rt.invalidate();
        rt.frame(0.0);
        assert!(
            rt.elements()
                .iter()
                .filter_map(|element| element.text.as_deref())
                .any(|text| text.contains("permission denied")),
            "the controller's autostart error stays visible in Settings"
        );
    }

    #[test]
    fn recording_bar_edits_quality_and_replay_length_from_the_library() {
        for (trigger, option, change) in [
            (
                "settings-bar-replay-length-trigger",
                "option0",
                laqtah_contract::RecordingChange::ReplaySeconds(60),
            ),
            (
                "settings-bar-resolution-trigger",
                "option0",
                laqtah_contract::RecordingChange::Quality(laqtah_contract::Quality {
                    width: 640,
                    height: 360,
                    fps: 30,
                }),
            ),
            (
                "settings-bar-fps-trigger",
                "option0",
                laqtah_contract::RecordingChange::Quality(laqtah_contract::Quality {
                    width: 1920,
                    height: 1080,
                    fps: 24,
                }),
            ),
            (
                "settings-bar-codec-trigger",
                "option1",
                laqtah_contract::RecordingChange::Codec(laqtah_contract::VideoCodec::Hevc),
            ),
            (
                "settings-bar-encoder-trigger",
                "option1",
                laqtah_contract::RecordingChange::Encoder(laqtah_contract::VideoEncoder::Cpu),
            ),
            (
                "settings-bar-bitrate-trigger",
                "option5",
                laqtah_contract::RecordingChange::VideoBitrate(20_000),
            ),
        ] {
            let (mut state, actions) = connected(CaptureStatus::Stopped);
            let sample = sample_settings();
            state.view = state::View::Library;
            state.defaults = sample.defaults;
            state.capabilities = sample.capabilities;
            let mut rt = Runtime::new(state, view::view, view::MIN_WINDOW, Env::new(true, 1.0));
            rt.frame(0.0);
            if trigger == "settings-bar-replay-length-trigger" {
                click(&mut rt, "bar-replay-trigger");
                assert!(rt.find("option0").is_none());
            } else {
                click(&mut rt, "bar-quality-menu");
                assert!(rt.find("settings-bar-resolution-trigger").is_some());
                assert!(rt.find("settings-bar-fps-trigger").is_some());
            }
            click(&mut rt, trigger);
            if trigger.contains("bitrate") {
                assert!(rt.find("option9").is_some(), "the 100 Mbps preset is offered");
            }
            click(&mut rt, option);
            assert_eq!(actions.try_recv(), Ok(Action::ChangeRecording(change)));
            assert!(actions.try_recv().is_err(), "one choice sends exactly one change");
            assert_eq!(rt.state.view, state::View::Library);
        }
    }

    #[test]
    fn quality_presets_set_resolution_fps_and_bitrate_in_one_change() {
        for (view, menu, trigger) in [
            (state::View::Library, "bar-quality-menu", "settings-bar-quality-preset-trigger"),
            (
                state::View::Settings,
                "settings-quality-preset-trigger",
                "settings-quality-preset-trigger",
            ),
        ] {
            let (mut state, actions) = connected(CaptureStatus::Stopped);
            let sample = sample_settings();
            state.view = view;
            state.settings_section = state::SettingsSection::Recording;
            state.defaults = sample.defaults;
            state.capabilities = sample.capabilities;
            let mut rt = Runtime::new(state, view::view, view::MIN_WINDOW, Env::new(true, 1.0));
            rt.frame(0.0);
            if view == state::View::Library {
                click(&mut rt, menu);
                assert!(rt.find("settings-bar-quality-preset-trigger").is_some());
            } else {
                assert!(rt.find("settings-quality-preset-trigger").is_some());
            }
            click(&mut rt, trigger);
            click(&mut rt, "option0");
            assert_eq!(
                actions.try_recv(),
                Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::QualityPreset {
                    quality: laqtah_contract::Quality { width: 640, height: 360, fps: 30 },
                    bitrate_kbps: 3_000,
                }))
            );
            assert!(actions.try_recv().is_err(), "one preset choice sends exactly one change");
        }
    }

    #[test]
    fn manual_quality_or_bitrate_edits_show_custom_without_rewriting_other_values() {
        let mut capture = sample_settings().defaults.unwrap().capture;
        capture.quality = laqtah_contract::Quality { width: 1920, height: 1080, fps: 30 };
        capture.video_bitrate_kbps = 15_000;
        assert_eq!(view::quality_preset_label(&capture), "High (1080p30, 15 Mbps)");

        capture.quality.fps = 60;
        assert_eq!(view::quality_preset_label(&capture), view::CUSTOM_PRESET_LABEL);
        assert_eq!(capture.video_bitrate_kbps, 15_000, "the bitrate was left alone");

        capture.quality = laqtah_contract::Quality { width: 1280, height: 720, fps: 30 };
        capture.video_bitrate_kbps = 7_000;
        assert_eq!(view::quality_preset_label(&capture), "Standard (720p30, 7 Mbps)");
        capture.video_bitrate_kbps = 10_000;
        assert_eq!(view::quality_preset_label(&capture), view::CUSTOM_PRESET_LABEL);
    }

    #[test]
    fn manual_resolution_choice_still_sends_only_the_quality_change() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        state.view = state::View::Library;
        state.defaults = sample.defaults;
        state.capabilities = sample.capabilities;
        let mut rt = Runtime::new(state, view::view, view::MIN_WINDOW, Env::new(true, 1.0));
        rt.frame(0.0);
        click(&mut rt, "bar-quality-menu");
        click(&mut rt, "settings-bar-resolution-trigger");
        click(&mut rt, "option0");
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::Quality(
                laqtah_contract::Quality { width: 640, height: 360, fps: 30 }
            )))
        );
        assert!(actions.try_recv().is_err());
    }

    #[test]
    fn recording_settings_explain_the_auto_storage_decision_and_disk_requirement() {
        let sample = sample_settings();
        let mut capture = sample.defaults.unwrap().capture;
        let mut memory = sample.capabilities.unwrap().memory.unwrap();
        memory.total_mb = 8192;
        memory.available_mb = 4096;
        memory.disk_free_mb = 200_000;
        memory.disk_replay_supported = true;
        capture.replay_seconds = 600;
        capture.video_bitrate_kbps = 50_000;

        let disk = view::buffer_budget_copy(&capture, Some(&memory));
        assert!(disk.contains("RAM budget is 2048 MB"), "{disk}");
        assert!(disk.contains("Auto will keep the ring on disk"), "{disk}");
        assert!(disk.contains("needs about 5041 MB free"), "{disk}");
        assert!(disk.contains("200000 MB is free"), "{disk}");

        capture.replay_seconds = 300;
        capture.video_bitrate_kbps = 15_000;
        memory.total_mb = 16_384;
        memory.available_mb = 8192;
        let ram = view::buffer_budget_copy(&capture, Some(&memory));
        assert!(ram.contains("RAM budget is 4096 MB"), "{ram}");
        assert!(ram.contains("Auto will use RAM"), "{ram}");
        assert!(!ram.contains("Auto replay storage cannot start"), "{ram}");

        let offline = view::buffer_budget_copy(&capture, None);
        assert!(!offline.contains("This machine's RAM budget"), "{offline}");
        assert!(offline.contains("Connect to the recorder"), "{offline}");

        let mut rt =
            Runtime::new(sample_settings(), view::view, view::MIN_WINDOW, Env::new(true, 1.0));
        rt.frame(0.0);
        rt.state.settings_section = state::SettingsSection::Recording;
        rt.frame(1.0 / 60.0);
        assert!(rt.find("settings-recording-budget").is_some());
    }

    #[test]
    fn full_session_disk_copy_names_the_container_the_minimum_and_the_hourly_estimate() {
        let mut capture = sample_settings().defaults.unwrap().capture;
        capture.mode = laqtah_contract::CaptureMode::Session;
        capture.video_bitrate_kbps = 15_000;
        capture.audio_source_ids = vec!["default-output".into(), "default-input".into()];
        let memory = laqtah_contract::MemoryInfo {
            total_mb: 16_384,
            available_mb: 8192,
            disk_free_mb: 50_000,
            disk_replay_supported: true,
        };
        let copy = view::session_disk_copy(&capture, Some(&memory));
        assert!(copy.contains("one MKV file"), "{copy}");
        assert!(copy.contains("one hour is about 6894 MB"), "{copy}");
        assert!(copy.contains("requires at least 2048 MB"), "{copy}");
        assert!(!copy.contains("less than one hour"), "{copy}");

        let low = laqtah_contract::MemoryInfo { disk_free_mb: 4_000, ..memory };
        let copy = view::session_disk_copy(&capture, Some(&low));
        assert!(copy.contains("less than one hour"), "{copy}");
        assert!(
            view::session_disk_warning_copy(&capture, Some(&low))
                .unwrap_or_default()
                .contains("can fill the disk")
        );
        assert!(view::session_disk_warning_copy(&capture, Some(&memory)).is_none());
        let tiny = laqtah_contract::MemoryInfo { disk_free_mb: 1_000, ..memory };
        assert!(
            view::session_disk_warning_copy(&capture, Some(&tiny))
                .unwrap_or_default()
                .contains("needs at least 2048 MB")
        );
    }

    #[test]
    fn replay_storage_select_sends_the_change() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Recording;
        state.defaults = sample.defaults;
        state.capabilities = sample.capabilities;
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("settings-replay-storage-trigger").is_some());
        click(&mut rt, "settings-replay-storage-trigger");
        click(&mut rt, "option2");
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::ReplayStorage(
                laqtah_contract::ReplayStorage::Disk
            )))
        );
        assert!(actions.try_recv().is_err(), "one choice sends exactly one change");
    }

    #[test]
    fn recording_settings_use_a_split_grouped_layout_with_a_mode_selector() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Recording;
        state.defaults = sample.defaults;
        state.capabilities = sample.capabilities;
        let mut rt = Runtime::new(state, view::view, (1320.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("settings-recording-mode").is_some());
        assert!(rt.find("settings-recording-capture").is_some());
        assert!(rt.find("settings-recording-replay").is_some());
        assert!(rt.find("settings-recording-encoding").is_some());
        assert!(rt.find("settings-recording-budget").is_some());
        assert!(rt.find("settings-recording-ring").is_some());
        assert!(
            rt.find("settings-target-trigger").is_none(),
            "capture target stays in the Recording menu"
        );
        assert!(rt.find("settings-quality-preset-trigger").is_some());
        assert!(rt.find("settings-replay-trigger").is_some());
        assert!(rt.find("settings-codec-trigger").is_some());
    }

    #[test]
    fn recording_settings_stack_cleanly_on_narrow_windows() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Recording;
        state.defaults = sample.defaults;
        state.capabilities = sample.capabilities;
        let mut rt = Runtime::new(state, view::view, view::MIN_WINDOW, Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("settings-recording-mode").is_some());
        assert!(rt.find("settings-recording-capture").is_some());
        assert!(rt.find("settings-recording-replay").is_some());
        assert!(rt.find("settings-recording-encoding").is_some());
        assert!(rt.find("settings-recording-budget").is_some());
        assert!(rt.find("settings-target-trigger").is_none());
        assert!(rt.find("settings-replay-storage-trigger").is_some());
        assert!(rt.find("settings-bitrate-trigger").is_some());
    }

    #[test]
    fn recording_settings_replace_duplicate_active_rows_with_a_compact_status() {
        let (mut state, actions) = connected(CaptureStatus::Ready);
        let sample = sample_settings();
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Recording;
        state.defaults = sample.defaults;
        state.capabilities = sample.capabilities;
        let mut rt = Runtime::new(state, view::view, (1320.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let elements = rt.elements();
        let texts: Vec<&str> =
            elements.iter().filter_map(|element| element.text.as_deref()).collect();
        assert!(!texts.contains(&"Active recording mode"));
        assert!(!texts.contains(&"Active replay storage"));
        assert!(
            texts.iter().any(|text| text.contains("Stop recording to change capture settings")),
            "the compact header still explains why controls are locked"
        );
        assert!(rt.find("settings-recording-budget").is_some());
        assert!(rt.find("settings-recording-mode").is_some());
        pick_segment(&mut rt, "settings-recording-mode", 1, 2);
        assert!(actions.try_recv().is_err(), "the mode selector is locked while recording");
    }

    #[test]
    fn full_session_settings_disable_replay_storage_and_show_the_disk_note() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Recording;
        let mut defaults = sample.defaults;
        defaults.as_mut().unwrap().capture.mode = laqtah_contract::CaptureMode::Session;
        state.defaults = defaults;
        state.capabilities = sample.capabilities;
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("settings-recording-mode").is_some());
        assert!(rt.find("settings-replay-storage-trigger").is_none());
        assert!(rt.find("settings-replay-trigger").is_none());
        assert!(rt.find("settings-recording-budget").is_none());
        assert!(rt.find("settings-session-disk").is_some());
        assert!(rt.find("bar-replay-trigger").is_none());
    }

    #[test]
    fn recording_mode_selector_switches_between_replay_and_full_session() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Recording;
        state.defaults = sample.defaults;
        state.capabilities = sample.capabilities;
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("settings-recording-mode").is_some());
        assert!(rt.find("settings-recording-budget").is_some());
        assert!(rt.find("settings-replay-storage-trigger").is_some());
        assert!(rt.find("settings-session-disk").is_none());

        // Picking the already selected mode does not send a duplicate change.
        pick_segment(&mut rt, "settings-recording-mode", 0, 2);
        assert!(actions.try_recv().is_err());

        pick_segment(&mut rt, "settings-recording-mode", 1, 2);
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::CaptureMode(
                laqtah_contract::CaptureMode::Session
            )))
        );
        assert!(actions.try_recv().is_err(), "picking Full session sends exactly one change");

        let mut defaults = rt.state.defaults.clone().unwrap();
        defaults.capture.mode = laqtah_contract::CaptureMode::Session;
        rt.state.apply(state::Update::Defaults(defaults));
        rt.state.apply(state::Update::SettingsFinished { toast_until: None });
        rt.invalidate();
        rt.frame(1.0 / 60.0);
        assert!(rt.find("settings-recording-mode").is_some());
        assert!(rt.find("settings-replay-storage-trigger").is_none());
        assert!(rt.find("settings-replay-trigger").is_none());
        assert!(rt.find("settings-recording-budget").is_none());
        assert!(rt.find("settings-session-disk").is_some());
        assert!(rt.find("settings-recording-capture").is_some());
        assert!(rt.find("settings-recording-encoding").is_some());
        assert!(rt.find("bar-replay-trigger").is_none());
        let texts: Vec<&str> =
            rt.elements().iter().filter_map(|element| element.text.as_deref()).collect();
        assert!(
            texts.iter().filter(|text| **text == "Full session").count() >= 2,
            "header subtitle and replay group label follow the mode"
        );
        assert!(texts.contains(&"Full session disk use"));

        // The recording menu switches its primary action to Start session.
        rt.state.view = state::View::Library;
        rt.invalidate();
        rt.frame(1.0 / 60.0);
        click(&mut rt, "bar-recording-menu");
        let label = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("quick-start"))
            .and_then(|element| element.label.or(element.text))
            .unwrap_or_default();
        assert_eq!(label, "Start session");
        rt.state.recording_menu_open = false;
        rt.state.view = state::View::Settings;
        rt.invalidate();
        rt.frame(1.0 / 60.0);

        pick_segment(&mut rt, "settings-recording-mode", 0, 2);
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::CaptureMode(
                laqtah_contract::CaptureMode::Replay
            )))
        );
        assert!(actions.try_recv().is_err(), "picking Replay buffer sends exactly one change");

        let mut defaults = rt.state.defaults.clone().unwrap();
        defaults.capture.mode = laqtah_contract::CaptureMode::Replay;
        rt.state.apply(state::Update::Defaults(defaults));
        rt.state.apply(state::Update::SettingsFinished { toast_until: None });
        rt.invalidate();
        rt.frame(1.0 / 60.0);
        assert!(rt.find("settings-replay-storage-trigger").is_some());
        assert!(rt.find("settings-recording-budget").is_some());
        assert!(rt.find("settings-session-disk").is_none());
        assert!(rt.find("bar-replay-trigger").is_some());
    }

    #[test]
    fn recording_mode_selector_disables_unavailable_or_locked_choices() {
        // Unsupported Full session stays visible but disabled with a clear hint.
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Recording;
        state.defaults = sample.defaults;
        state.capabilities = sample.capabilities;
        state.capabilities.as_mut().unwrap().supports_session_recording = false;
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("settings-recording-mode").is_some());
        assert!(
            rt.elements().iter().filter_map(|element| element.text.as_deref()).any(|text| {
                text == "Full session recording is not available with this capture engine yet."
            }),
            "the hint explains why Full session is unavailable"
        );
        pick_segment(&mut rt, "settings-recording-mode", 1, 2);
        assert!(actions.try_recv().is_err(), "unsupported Full session is disabled");

        // Replay stays available from a session default even when Full session is unsupported.
        rt.state.defaults.as_mut().unwrap().capture.mode = laqtah_contract::CaptureMode::Session;
        rt.invalidate();
        rt.frame(1.0 / 60.0);
        pick_segment(&mut rt, "settings-recording-mode", 0, 2);
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::CaptureMode(
                laqtah_contract::CaptureMode::Replay
            )))
        );
        assert!(actions.try_recv().is_err());

        // A pending settings write locks the selector even while stopped.
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Recording;
        state.defaults = sample.defaults;
        state.capabilities = sample.capabilities;
        state.settings_saving = true;
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.frame(0.0);
        pick_segment(&mut rt, "settings-recording-mode", 1, 2);
        assert!(actions.try_recv().is_err(), "saving settings locks the mode selector");
    }

    #[test]
    fn a_full_session_recording_offers_stop_but_no_replay_save() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        state.capture = Some(session_capture(CaptureStatus::Recording));
        state.defaults = sample.defaults;
        state.capabilities = sample.capabilities;
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 2.0));
        rt.frame(0.0);
        click(&mut rt, "bar-recording-menu");
        assert!(rt.find("quick-stop").is_some());
        assert!(rt.find("quick-save").is_none());
        assert!(rt.find("save-length-trigger").is_none());
        assert!(
            rt.elements()
                .iter()
                .filter_map(|element| element.text.as_deref())
                .any(|text| text.starts_with("Recording session · ")),
            "the session timer replaces the replay buffer copy"
        );
    }

    #[test]
    fn a_full_session_start_button_says_start_session() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        let mut defaults = sample.defaults;
        defaults.as_mut().unwrap().capture.mode = laqtah_contract::CaptureMode::Session;
        state.defaults = defaults;
        state.capabilities = sample.capabilities;
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 2.0));
        rt.frame(0.0);
        click(&mut rt, "bar-recording-menu");
        let label = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("quick-start"))
            .and_then(|element| element.label.or(element.text))
            .unwrap_or_default();
        assert_eq!(label, "Start session");
        click(&mut rt, "quick-start");
        assert_eq!(actions.try_recv(), Ok(Action::Start));
    }

    #[test]
    fn disk_storage_is_hidden_when_the_engine_is_ram_only() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Recording;
        state.defaults = sample.defaults;
        state.capabilities = sample.capabilities;
        if let Some(caps) = state.capabilities.as_mut()
            && let Some(memory) = caps.memory.as_mut()
        {
            memory.disk_replay_supported = false;
        }
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.frame(0.0);
        click(&mut rt, "settings-replay-storage-trigger");
        assert!(rt.find("option1").is_some(), "RAM is still offered");
        assert!(rt.find("option2").is_none(), "Disk is not offered on a RAM-only engine");
    }

    #[test]
    fn recording_settings_send_codec_encoder_and_bitrate_choices() {
        for (trigger, option, change) in [
            (
                "settings-codec-trigger",
                "option1",
                laqtah_contract::RecordingChange::Codec(laqtah_contract::VideoCodec::Hevc),
            ),
            (
                "settings-encoder-trigger",
                "option1",
                laqtah_contract::RecordingChange::Encoder(laqtah_contract::VideoEncoder::Cpu),
            ),
            (
                "settings-bitrate-trigger",
                "option5",
                laqtah_contract::RecordingChange::VideoBitrate(20_000),
            ),
        ] {
            let (mut state, actions) = connected(CaptureStatus::Stopped);
            let sample = sample_settings();
            state.view = state::View::Settings;
            state.settings_section = state::SettingsSection::Recording;
            state.defaults = sample.defaults;
            state.capabilities = sample.capabilities;
            let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 1.0));
            rt.frame(0.0);
            assert!(rt.find("settings-codec-trigger").is_some());
            assert!(rt.find("settings-encoder-trigger").is_some());
            assert!(rt.find("settings-bitrate-trigger").is_some());
            click(&mut rt, trigger);
            if trigger.contains("bitrate") {
                assert!(rt.find("option9").is_some(), "the 100 Mbps preset is offered");
            }
            click(&mut rt, option);
            assert_eq!(actions.try_recv(), Ok(Action::ChangeRecording(change)));
            assert!(actions.try_recv().is_err(), "one choice sends exactly one change");
            assert_eq!(rt.state.view, state::View::Settings);
        }
    }

    #[test]
    fn unsupported_codecs_are_not_offered() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Recording;
        state.defaults = sample.defaults;
        state.capabilities = sample.capabilities;
        if let Some(caps) = state.capabilities.as_mut() {
            caps.video_codecs =
                vec![laqtah_contract::VideoCodec::H264, laqtah_contract::VideoCodec::Av1];
        }
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.frame(0.0);
        click(&mut rt, "settings-codec-trigger");
        assert!(rt.find("option1").is_some());
        assert!(rt.find("option2").is_none(), "HEVC was not advertised by the engine");
        click(&mut rt, "option1");
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::Codec(
                laqtah_contract::VideoCodec::Av1
            )))
        );
        assert!(actions.try_recv().is_err(), "one choice sends exactly one change");
    }

    #[test]
    fn a_shortcut_callback_saves_with_its_own_clip_length() {
        let (mut state, actions) = connected(CaptureStatus::Ready);
        state.save_with_seconds(Some(30));
        assert_eq!(actions.try_recv(), Ok(Action::Save(Some(30))));
        state.pending = None;
        state.save_with_seconds(None);
        assert_eq!(actions.try_recv(), Ok(Action::Save(None)));
    }

    #[test]
    fn settings_adds_and_removes_clip_key_rows() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Desktop;
        state.desktop = Some(desktop_with_extra_keys());
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 2.0));
        rt.frame(0.0);

        assert!(rt.find("shortcut-row-0-key").is_some());
        assert!(rt.find("shortcut-row-1-key").is_some());
        click(&mut rt, "shortcut-add");
        assert_eq!(rt.state.shortcut_drafts.len(), 1);
        assert!(rt.find("shortcut-draft-0-key").is_some());
        click(&mut rt, "shortcut-draft-0-remove");
        assert!(rt.state.shortcut_drafts.is_empty());

        click(&mut rt, "shortcut-row-1-remove");
        assert_eq!(actions.try_recv(), Ok(Action::RemoveShortcut("CTRL+SHIFT+F10".into())));
    }

    #[test]
    fn the_environment_page_shows_update_status_and_queues_check_and_skip() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Environment;
        state.update_status = Some(update_status());
        let mut rt = Runtime::new(state, view::view, (1180.0, 1000.0), Env::new(true, 2.0));
        rt.frame(0.0);

        assert!(rt.find("settings-update-channel").is_some());
        assert!(rt.find("settings-update-automatic").is_some());
        assert!(rt.find("settings-update-open").is_some());
        assert!(rt.find("settings-update-full-notes").is_some());

        click(&mut rt, "settings-update-skip");
        assert_eq!(actions.try_recv(), Ok(Action::SkipUpdate("0.2.0".into())));
        click(&mut rt, "settings-update-check");
        assert_eq!(actions.try_recv(), Ok(Action::CheckForUpdates));
        assert!(rt.state.update_checking);
    }

    #[test]
    fn the_environment_page_saves_automatic_update_checks() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Environment;
        state.update_status =
            Some(laqtah_contract::UpdateStatus { enabled: true, ..update_status() });
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 2.0));
        rt.frame(0.0);

        click(&mut rt, "settings-update-automatic");
        assert_eq!(
            actions.try_recv(),
            Ok(Action::SetUpdateSettings {
                enabled: false,
                channel: laqtah_contract::UpdateChannel::Stable,
            })
        );
    }

    #[test]
    fn the_environment_page_switches_channel_and_shows_bundled_notes() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Environment;
        state.update_status = Some(update_status());
        let mut rt = Runtime::new(state, view::view, (1180.0, 1200.0), Env::new(true, 2.0));
        rt.frame(0.0);

        click(&mut rt, "segment1");
        assert_eq!(
            actions.try_recv(),
            Ok(Action::SetUpdateSettings {
                enabled: true,
                channel: laqtah_contract::UpdateChannel::Dev,
            })
        );

        rt.state.settings_saving = false;
        click(&mut rt, "settings-whats-new-toggle");
        assert!(rt.state.update_notes_open);
        assert!(rt.find("settings-whats-new").is_some());
        assert!(rt.find("settings-whats-new-toggle").is_some());
    }

    #[test]
    fn a_json_dev_notes_feed_has_no_full_notes_button_but_keeps_the_update_button() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Environment;
        let mut status = update_status();
        if let Some(update) = status.available.as_mut() {
            update.notes_url = "https://example.com/laqtah/dev-notes.json".into();
        }
        state.update_status = Some(status);
        let mut rt = Runtime::new(state, view::view, (1180.0, 1000.0), Env::new(true, 2.0));
        rt.frame(0.0);

        assert!(rt.find("settings-update-full-notes").is_none());
        assert!(rt.find("settings-update-open").is_some());
    }

    #[test]
    fn the_environment_page_shows_about_values() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Environment;
        state.capabilities = Some(capabilities());
        state.library = Some(library());
        let mut rt = Runtime::new(state, view::view, (1180.0, 1500.0), Env::new(true, 2.0));
        rt.frame(0.0);

        assert!(rt.find("settings-about").is_some());
        let texts =
            rt.elements().into_iter().filter_map(|element| element.text).collect::<Vec<_>>();
        let contract_version = laqtah_contract::CONTRACT_VERSION.to_string();
        assert!(texts.iter().any(|text| text.as_str() == env!("CARGO_PKG_VERSION")), "{texts:?}");
        assert!(texts.iter().any(|text| text == &contract_version), "{texts:?}");
        assert!(texts.iter().any(|text| text.as_str() == "gpu-screen-recorder 5.2.4"), "{texts:?}");
        assert!(texts.iter().any(|text| text == &library().root), "{texts:?}");
    }

    #[test]
    fn the_environment_page_lists_dev_changes() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Environment;
        let mut status = update_status();
        if let Some(update) = status.available.as_mut() {
            update.changes = vec![laqtah_contract::UpdateChange {
                title: "Fix the save race".into(),
                url: "https://github.com/its4lion/laqtah/pull/42".into(),
            }];
        }
        state.update_status = Some(status);
        let mut rt = Runtime::new(state, view::view, (1180.0, 1200.0), Env::new(true, 2.0));
        rt.frame(0.0);
        assert!(rt.find("settings-update-change-0").is_some());
        assert!(rt.find("settings-whats-new").is_some());
    }

    #[test]
    fn a_recorded_chord_targets_the_clip_key_row_that_asked_for_it() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Desktop;
        state.desktop = Some(desktop_with_extra_keys());
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 2.0));
        rt.frame(0.0);

        click(&mut rt, "shortcut-row-0-key");
        let chord: rune::Shortcut = "ctrl+alt+f9".parse().unwrap();
        for pressed in [true, false] {
            rt.physical_input(rune::PhysicalInput::Key {
                key: chord.physical_key(),
                mods: chord.modifiers(),
                pressed,
                repeat: false,
                text: None,
                consumed_mods: Default::default(),
            });
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(
            actions.try_recv(),
            Ok(Action::RebindShortcut {
                previous_trigger: "CTRL+SHIFT+F9".into(),
                preferred_trigger: "CTRL+ALT+F9".into(),
                seconds: Some(30),
            })
        );
    }

    #[test]
    fn a_new_clip_key_sends_its_draft_length_and_disappears() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Desktop;
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 2.0));
        rt.frame(0.0);

        click(&mut rt, "shortcut-add");
        click(&mut rt, "shortcut-draft-0-key");
        let chord: rune::Shortcut = "ctrl+alt+f9".parse().unwrap();
        for pressed in [true, false] {
            rt.physical_input(rune::PhysicalInput::Key {
                key: chord.physical_key(),
                mods: chord.modifiers(),
                pressed,
                repeat: false,
                text: None,
                consumed_mods: Default::default(),
            });
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(
            actions.try_recv(),
            Ok(Action::BindShortcut { preferred_trigger: "CTRL+ALT+F9".into(), seconds: Some(30) })
        );
        assert!(rt.state.shortcut_drafts.is_empty());
    }

    #[test]
    fn choosing_a_clip_key_length_updates_that_binding() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Desktop;
        state.desktop = Some(desktop_with_extra_keys());
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 2.0));
        rt.frame(0.0);

        click(&mut rt, "shortcut-row-0-seconds-trigger");
        click(&mut rt, "option1");
        assert_eq!(
            actions.try_recv(),
            Ok(Action::BindShortcut {
                preferred_trigger: "CTRL+SHIFT+F9".into(),
                seconds: Some(60),
            })
        );
    }

    #[test]
    fn the_replay_popover_lists_the_primary_and_clip_keys_compactly() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        state.desktop = Some(desktop_with_extra_keys());
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 2.0));
        rt.frame(0.0);
        click(&mut rt, "bar-replay-trigger");
        assert!(rt.find("replay-shortcut-0").is_some());
        assert!(rt.find("replay-shortcut-1").is_some());
        assert!(rt.find("replay-shortcut-2").is_some());
    }

    #[test]
    fn recording_bar_opens_the_save_key_controls() {
        let (mut state, actions) = connected(CaptureStatus::Ready);
        let sample = sample_settings();
        state.defaults = sample.defaults;
        state.capabilities = sample.capabilities;
        let mut rt = Runtime::new(state, view::view, view::MIN_WINDOW, Env::new(true, 1.0));
        rt.frame(0.0);
        click(&mut rt, "bar-replay-trigger");
        click(&mut rt, "settings-bar-replay-length-trigger");
        assert!(rt.find("option0").is_none());
        assert!(actions.try_recv().is_err());
        click(&mut rt, "replay-configure-key");
        let chord: rune::Shortcut = "ctrl+alt+f8".parse().unwrap();
        for pressed in [true, false] {
            rt.physical_input(rune::PhysicalInput::Key {
                key: chord.physical_key(),
                mods: chord.modifiers(),
                pressed,
                repeat: false,
                text: None,
                consumed_mods: Default::default(),
            });
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(
            actions.try_recv(),
            Ok(Action::BindShortcut { preferred_trigger: "CTRL+ALT+F8".into(), seconds: None })
        );
        assert_eq!(rt.state.view, state::View::Library);
    }

    #[test]
    fn escape_clears_the_shortcut_only_during_inline_capture() {
        let (state, actions) = connected(CaptureStatus::Stopped);
        let mut rt = Runtime::new(state, view::view, view::MIN_WINDOW, Env::new(true, 1.0));
        rt.frame(0.0);
        click(&mut rt, "bar-replay-trigger");
        click(&mut rt, "replay-configure-key");
        for pressed in [true, false] {
            rt.physical_input(rune::PhysicalInput::Key {
                key: rune::PhysicalKeyCode::Escape,
                mods: Default::default(),
                pressed,
                repeat: false,
                text: None,
                consumed_mods: Default::default(),
            });
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(actions.try_recv(), Ok(Action::DisableShortcut));
        assert!(rt.state.replay_menu_open);

        rt.key(rune::KeyEvent { key: rune::Key::Escape, mods: Default::default() });
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.replay_menu_open);
        assert!(actions.try_recv().is_err());
    }

    #[test]
    fn recording_menu_is_attached_and_opens_audio_settings() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        state.view = state::View::Library;
        state.defaults = sample.defaults;
        state.capabilities = sample.capabilities;
        let mut rt = Runtime::new(state, view::view, (760.0, 520.0), Env::new(true, 1.0));
        rt.frame(0.0);
        click(&mut rt, "bar-recording-menu");
        assert!(rt.state.recording_menu_open);
        let (tab, _) = rt.presented("bar-recording-tab").unwrap();
        let (panel, _) = rt.presented("recording-menu").unwrap();
        let (sidebar, _) = rt.presented("sidebar").unwrap();
        assert!(
            (sidebar[0] + sidebar[2] - tab[0]).abs() < 1.0,
            "the first toolbar tab starts at the sidebar/workspace border"
        );
        assert!((tab[0] - panel[0]).abs() < 1.0);
        assert!((tab[1] + tab[3] - panel[1]).abs() < 1.0);
        assert!(
            panel[0] >= sidebar[0] + sidebar[2] - 1.0,
            "the dropdown stays out of the sidebar column"
        );

        click(&mut rt, "quick-manage-audio");
        assert_eq!(actions.try_recv(), Ok(Action::RefreshCapabilities));
        assert_eq!(actions.try_recv(), Ok(Action::ReadSettings));
        assert_eq!(rt.state.view, state::View::Settings);
        assert_eq!(rt.state.settings_section, state::SettingsSection::Audio);
        assert!(!rt.state.recording_menu_open);
    }

    #[test]
    fn recording_menu_saves_game_window_and_requests_a_fresh_picker() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        state.defaults = sample.defaults;
        state.capabilities = sample.capabilities;
        state.view = state::View::Library;
        let mut rt = Runtime::new(state, view::view, (760.0, 520.0), Env::new(true, 1.0));
        rt.frame(0.0);
        click(&mut rt, "bar-recording-menu");
        click(&mut rt, "quick-switch-capture");
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::Target("portal".into())))
        );
        let mut defaults = rt.state.defaults.clone().unwrap();
        defaults.capture.target_id = "portal".into();
        rt.state.apply(state::Update::Defaults(defaults));
        rt.state.apply(state::Update::SettingsFinished { toast_until: None });
        // Close and reopen to render the controller's acknowledgement in the headless runtime.
        rt.key(rune::KeyEvent { key: rune::Key::Escape, mods: Default::default() });
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.recording_menu_open);
        click(&mut rt, "bar-recording-menu");
        click(&mut rt, "quick-start");
        assert_eq!(actions.try_recv(), Ok(Action::StartWithPicker));
    }

    #[test]
    fn switch_to_screen_restores_the_last_display() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        let mut defaults = sample.defaults.unwrap();
        defaults.capture.target_id = "portal".into();
        state.defaults = Some(defaults);
        let mut caps = sample.capabilities.unwrap();
        let mut monitor = caps.capture_targets[0].clone();
        monitor.id = "HDMI-A-1".into();
        caps.capture_targets.push(monitor);
        state.capabilities = Some(caps);
        state.last_screen_target = Some("HDMI-A-1".into());
        let mut rt = Runtime::new(state, view::view, (760.0, 520.0), Env::new(true, 1.0));
        rt.frame(0.0);
        click(&mut rt, "bar-recording-menu");
        click(&mut rt, "quick-switch-capture");
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::Target(
                "HDMI-A-1".into()
            )))
        );
    }

    #[test]
    fn replay_dropdown_sends_only_the_selected_change() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        state.view = state::View::Settings;
        state.defaults = sample.defaults;
        state.capabilities = sample.capabilities;
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.frame(0.0);
        click(&mut rt, "settings-replay-trigger");
        click(&mut rt, "option0");
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::ReplaySeconds(60)))
        );
        assert!(rt.state.settings_saving);
        assert_eq!(rt.state.defaults.as_ref().unwrap().capture.replay_seconds, 300);
    }

    #[test]
    fn per_source_volume_can_change_while_a_capture_is_running() {
        let (mut state, actions) = connected(CaptureStatus::Ready);
        let sample = sample_settings();
        state.defaults = sample.defaults;
        state.capabilities = sample.capabilities;
        state.change_audio_volume("default-input".into(), 40);
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeAudioVolume { id: "default-input".into(), percent: 40 })
        );
        assert_eq!(state.defaults.as_ref().unwrap().capture.audio_volume("default-input"), 40);
    }

    #[test]
    fn audio_settings_show_unified_sources_and_keep_source_actions() {
        // The window's app id is the installed desktop entry's name, so the compositor shows the
        // Laqtah icon in its title bar and task switcher instead of a generic fallback.
        rune::set_app_id("laqtah");

        let (bridge, actions) = Bridge::channel();
        let mut state = State::new(bridge, Startup::default(), None);
        let sample = sample_settings();
        state.view = state::View::Settings;
        state.capture = sample.capture;
        state.connection = Connection::Ready;
        state.defaults = sample.defaults;
        state.capabilities = sample.capabilities;
        state.audio_sources_expanded = true;
        state.audio_mode = state::AudioMode::Separate;
        let mut rt = Runtime::new(state, view::view, (1180.0, 1600.0), Env::new(true, 1.0));
        rt.frame(0.0);
        click(&mut rt, "settings-audio-nav");
        assert_eq!(actions.try_recv(), Ok(Action::RefreshCapabilities));
        assert!(rt.find("settings-replay-trigger").is_none());
        assert!(rt.find("settings-audio-layout").is_some());
        assert!(rt.find("settings-audio-separate").is_some());
        assert!(rt.find("settings-audio-microphone-card").is_some(), "microphone section");
        assert!(rt.find("settings-audio-microphone").is_some(), "microphone device select");
        assert!(rt.find("settings-audio-default-input").is_some(), "microphone switch");
        assert!(rt.find("settings-audio-combined-mix").is_some());
        assert!(rt.find("settings-audio-bitrate-trigger").is_some());
        assert!(rt.find("settings-audio-add-source").is_some());
        // Devices and applications are shown in one expanded list.
        assert!(rt.find("settings-audio-default-output").is_some());
        assert!(rt.find("settings-audio-game-bus").is_some());
        assert!(rt.find("settings-audio-firefox").is_some());
        click(&mut rt, "settings-audio-game-bus");
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::AudioSource {
                id: "game-bus".into(),
                enabled: true
            }))
        );
        rt.state.apply(state::Update::SettingsFinished { toast_until: None });
        rt.frame(1.0 / 60.0);

        // A selected row's slider commits the per-source level through the bridge.
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        let ([x, y, w, h], _) = rt.presented("settings-audio-volume-default-input").unwrap();
        let (px, py) = (x + w - 9.0, y + h * 0.5);
        rt.pointer_move(px, py);
        rt.frame(1.0 / 60.0);
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeAudioVolume { id: "default-input".into(), percent: 150 })
        );
        assert_eq!(rt.state.defaults.as_ref().unwrap().capture.audio_volume("default-input"), 150);
    }

    #[test]
    fn audio_layout_switches_between_default_output_and_unified_sources() {
        rune::set_app_id("laqtah");
        let (bridge, actions) = Bridge::channel();
        let mut state = State::new(bridge, Startup::default(), None);
        let sample = sample_settings();
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Audio;
        state.capture = sample.capture;
        state.connection = Connection::Ready;
        state.defaults = sample.defaults;
        state.capabilities = sample.capabilities;
        state.audio_sources_expanded = true;
        let mut rt = Runtime::new(state, view::view, (1180.0, 1600.0), Env::new(true, 1.0));
        rt.frame(0.0);
        click(&mut rt, "settings-audio-nav");
        assert_eq!(actions.try_recv(), Ok(Action::RefreshCapabilities));

        // All PC audio lists every playback output, not only the default.
        assert!(rt.find("settings-audio-all-summary").is_some());
        assert!(rt.find("settings-audio-all-speakers").is_some());
        assert!(rt.find("settings-audio-all-game-bus").is_some());
        assert!(rt.find("settings-audio-all-default-output").is_none());
        assert!(rt.find("settings-audio-firefox").is_none());

        // Separate sources shows the unified device + application list.
        pick_segment(&mut rt, "settings-audio-layout", 1, 2);
        assert_eq!(rt.state.audio_mode, state::AudioMode::Separate);
        assert!(rt.find("settings-audio-separate").is_some());
        assert!(rt.find("settings-audio-default-output").is_some());
        assert!(rt.find("settings-audio-game-bus").is_some());
        assert!(rt.find("settings-audio-firefox").is_some());
        assert!(rt.find("settings-audio-app-icon-firefox").is_some());
        click(&mut rt, "settings-audio-firefox");
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::AudioSource {
                id: "firefox".into(),
                enabled: true,
            }))
        );
        rt.state.apply(state::Update::SettingsFinished { toast_until: None });
        rt.frame(1.0 / 60.0);

        // The add-source button hides unavailable rows without changing the selection.
        rt.update(|s, _| s.audio_sources_expanded = false);
        rt.frame(1.0 / 60.0);
        assert!(rt.find("settings-audio-firefox").is_none());
        assert!(rt.find("settings-audio-add-source").is_some());
        click(&mut rt, "settings-audio-add-source");
        assert!(rt.state.audio_sources_expanded);
        assert!(rt.find("settings-audio-firefox").is_some());
    }

    #[test]
    fn separate_layout_without_apps_still_shows_devices() {
        let mut state = sample_settings();
        state.audio_mode = state::AudioMode::Separate;
        state.audio_sources_expanded = true;
        let mut capabilities = state.capabilities.take().unwrap();
        capabilities
            .audio_sources
            .retain(|source| source.kind != laqtah_contract::AudioSourceKind::Application);
        state.capabilities = Some(capabilities);
        let mut rt = Runtime::new(state, view::view, (1180.0, 1600.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("settings-audio-game-bus").is_some());
        assert!(rt.find("settings-audio-default-output").is_some());
        assert!(rt.find("settings-audio-firefox").is_none());
        assert!(rt.find("settings-audio-empty").is_none());
    }

    #[test]
    fn entering_audio_requests_capabilities_and_throttles_the_next_tick() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Recording;

        state.select_settings_section(state::SettingsSection::Audio);
        assert_eq!(actions.try_recv(), Ok(Action::RefreshCapabilities));

        state.tick(0.0);
        assert!(
            actions.try_recv().is_err(),
            "a tick within the throttle window must not request capabilities again"
        );
    }

    #[test]
    fn the_microphone_test_polls_only_while_audio_is_open_and_idle() {
        use std::time::Instant;

        let (mut state, actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Audio;
        state.defaults = sample.defaults;
        state.capabilities = sample.capabilities;
        state.last_capabilities_refresh = Some(Instant::now());

        // The first tick arms the interval; it must not send an immediate request.
        state.tick(0.0);
        assert!(actions.try_recv().is_err(), "arming the meter is quiet");
        state.mic_level_polled_at = Some(Instant::now() - state::MIC_LEVEL_INTERVAL);
        state.tick(0.0);
        let Action::MicLevel { id, token } = actions.try_recv().unwrap() else {
            panic!("expected one microphone level poll");
        };
        assert_eq!(id, "default-input");

        // A second tick while that reply is in flight must not queue another request.
        state.mic_level_polled_at = Some(Instant::now() - state::MIC_LEVEL_INTERVAL);
        state.tick(0.0);
        assert!(actions.try_recv().is_err(), "one request per tick, never a queue");

        state.apply(state::Update::MicLevel { token, level: 42, reason: None });
        assert_eq!(state.mic_level, 42);

        // Leaving the page clears the meter and stops polling.
        state.view = state::View::Library;
        state.tick(0.0);
        assert!(actions.try_recv().is_err());
        assert_eq!(state.mic_level, 0);

        // Re-entering starts with a fresh armed interval.
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Audio;
        state.last_capabilities_refresh = Some(Instant::now());
        state.tick(0.0);
        state.mic_level_polled_at = Some(Instant::now() - state::MIC_LEVEL_INTERVAL);
        state.tick(0.0);
        let Action::MicLevel { token, .. } = actions.try_recv().unwrap() else {
            panic!("expected a poll after re-entering Audio");
        };
        state.apply(state::Update::MicLevel { token, level: 30, reason: None });
        assert_eq!(state.mic_level, 30);

        // Starting a recording owns the microphone: stop polling and clear the meter.
        state.capture = Some(capture(CaptureStatus::Ready));
        state.last_capabilities_refresh = Some(Instant::now());
        state.tick(0.0);
        assert!(actions.try_recv().is_err(), "a running capture must stop the test meter");
        assert_eq!(state.mic_level, 0);
    }

    #[test]
    fn the_audio_card_shows_the_mic_test_and_sends_the_mono_change() {
        rune::set_app_id("laqtah");
        let (bridge, actions) = Bridge::channel();
        let mut state = State::new(bridge, Startup::default(), None);
        let sample = sample_settings();
        state.view = state::View::Settings;
        state.capture = sample.capture;
        state.connection = Connection::Ready;
        state.defaults = sample.defaults;
        state.capabilities = sample.capabilities;
        state.mic_level = 42;
        let mut rt = Runtime::new(state, view::view, (1180.0, 1600.0), Env::new(true, 1.0));
        rt.frame(0.0);
        click(&mut rt, "settings-audio-nav");
        assert_eq!(actions.try_recv(), Ok(Action::RefreshCapabilities));
        assert!(rt.find("settings-audio-mic-test").is_some());
        assert!(rt.find("settings-audio-mic-level").is_some());
        assert!(rt.find("settings-audio-mic-level-bar").is_some());
        assert!(rt.find("settings-audio-mono-input").is_some());
        assert!(!rt.state.defaults.as_ref().unwrap().capture.mic_mono);
        click(&mut rt, "settings-audio-mic-mono");
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::MicMono(true)))
        );
        assert!(actions.try_recv().is_err(), "one switch flip sends one change");
    }

    #[test]
    fn an_unavailable_mic_meter_says_so_instead_of_showing_a_zero_bar() {
        let mut state = sample_settings();
        state.mic_level_reason = Some("parec could not start: No such file or directory".into());
        let mut rt = Runtime::new(state, view::view, (1180.0, 1600.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("settings-audio-mic-unavailable").is_some());
        assert!(rt.find("settings-audio-mic-level-bar").is_none());
    }

    #[test]
    fn audio_page_refresh_button_requests_capabilities() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Audio;
        state.audio_mode = state::AudioMode::Separate;
        state.defaults = sample.defaults;
        state.capabilities = sample.capabilities;
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(actions.try_recv().is_err());

        rt.state.refresh_capabilities();
        assert_eq!(actions.try_recv(), Ok(Action::RefreshCapabilities));
    }

    #[test]
    fn audio_event_lines_are_matched_and_bursts_coalesced() {
        use std::time::{Duration, Instant};

        for line in [
            "Event 'new' on sink-input #61",
            "Event 'remove' on source-output #8",
            "Event 'change' on sink #0",
            "Event 'new' on source #2",
        ] {
            assert!(crate::bridge::audio_event_is_relevant(line), "{line}");
        }
        assert!(!crate::bridge::audio_event_is_relevant("Event 'change' on server #0"));

        let start = Instant::now();
        assert!(crate::bridge::audio_debounce_allows(None, start));
        assert!(!crate::bridge::audio_debounce_allows(
            Some(start),
            start + Duration::from_millis(299)
        ));
        assert!(crate::bridge::audio_debounce_allows(
            Some(start),
            start + crate::bridge::AUDIO_EVENT_DEBOUNCE
        ));
    }

    #[test]
    fn audio_capabilities_poll_fast_with_events_and_slow_without() {
        use std::time::{Duration, Instant};

        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Audio;

        state.audio_watch_active = false;
        state.last_capabilities_refresh = Some(Instant::now() - Duration::from_secs(4));
        state.tick(0.0);
        assert!(actions.try_recv().is_err(), "without events the fallback waits 10 s");

        state.audio_watch_active = true;
        state.last_capabilities_refresh = Some(Instant::now() - Duration::from_secs(4));
        state.tick(0.0);
        assert_eq!(actions.try_recv(), Ok(Action::RefreshCapabilities));
    }

    #[test]
    fn refreshed_audio_sources_keep_the_layout_and_current_selection() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        state.view = state::View::Settings;
        state.settings_section = state::SettingsSection::Audio;
        state.defaults = sample.defaults;
        state.capabilities = sample.capabilities;
        state.audio_mode = state::AudioMode::Separate;
        state.audio_sources_expanded = true;
        if let Some(defaults) = &mut state.defaults {
            defaults.capture.audio_source_ids = vec!["default-input".into(), "music".into()];
        }
        let mut capabilities = state.capabilities.clone().unwrap();
        capabilities.audio_sources.push(laqtah_contract::AudioSource {
            id: "steam".into(),
            label: "Steam".into(),
            kind: laqtah_contract::AudioSourceKind::Application,
        });
        state.apply(state::Update::Capabilities(capabilities));

        assert_eq!(state.audio_mode, state::AudioMode::Separate);
        let selected = &state.defaults.as_ref().unwrap().capture.audio_source_ids;
        assert!(selected.contains(&"music".to_string()));
        assert!(selected.contains(&"default-input".to_string()));

        let mut rt = Runtime::new(state, view::view, (1180.0, 1600.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("settings-audio-steam").is_some(), "the new app row appears");
        assert!(rt.find("settings-audio-music").is_some(), "the existing selection stays");
        assert!(rt.find("settings-audio-microphone").is_some(), "the microphone stays selected");
    }

    #[test]
    fn all_pc_audio_layout_enables_every_playback_output() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        let mut defaults = sample.defaults.unwrap();
        defaults.capture.audio_source_ids.clear();
        state.defaults = Some(defaults);
        state.capabilities = sample.capabilities;
        state.audio_mode = state::AudioMode::Separate;

        state.set_audio_mode(state::AudioMode::AllPcAudio);
        assert_eq!(state.audio_mode, state::AudioMode::AllPcAudio);
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::AudioSource {
                id: "speakers".into(),
                enabled: true,
            }))
        );
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::AudioSource {
                id: "game-bus".into(),
                enabled: true,
            }))
        );
        // "All PC audio" must not turn any microphone on by itself.
        assert!(actions.try_recv().is_err());

        // Separate sources leaves the existing selection alone when there is nothing to disable.
        state.apply(state::Update::SettingsFinished { toast_until: None });
        state.set_audio_mode(state::AudioMode::Separate);
        assert_eq!(state.audio_mode, state::AudioMode::Separate);
        assert!(actions.try_recv().is_err());
    }

    #[test]
    fn all_pc_audio_migrates_legacy_default_output_to_all_outputs() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        let mut defaults = sample.defaults.unwrap();
        defaults.capture.audio_source_ids = vec!["default-output".into(), "default-input".into()];
        state.defaults = Some(defaults);
        state.apply(state::Update::Capabilities(sample.capabilities.unwrap()));
        assert_eq!(state.audio_mode, state::AudioMode::AllPcAudio);
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::AudioSource {
                id: "default-output".into(),
                enabled: false,
            }))
        );
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::AudioSource {
                id: "speakers".into(),
                enabled: true,
            }))
        );
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::AudioSource {
                id: "game-bus".into(),
                enabled: true,
            }))
        );
        assert!(actions.try_recv().is_err());
    }

    #[test]
    fn all_pc_audio_falls_back_to_the_default_output_without_explicit_outputs() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        let mut defaults = sample.defaults.unwrap();
        defaults.capture.audio_source_ids.clear();
        state.defaults = Some(defaults);
        let mut capabilities = sample.capabilities.unwrap();
        capabilities.audio_sources.retain(|source| {
            !matches!(
                source.kind,
                laqtah_contract::AudioSourceKind::Output
                    | laqtah_contract::AudioSourceKind::OutputMonitor
            )
        });
        state.capabilities = Some(capabilities);
        state.audio_mode = state::AudioMode::Separate;
        state.set_audio_mode(state::AudioMode::AllPcAudio);
        assert_eq!(state.audio_mode, state::AudioMode::AllPcAudio);
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::AudioSource {
                id: "default-output".into(),
                enabled: true,
            }))
        );
        assert!(actions.try_recv().is_err());
    }

    #[test]
    fn switching_to_all_pc_audio_includes_playback_devices_and_keeps_microphones() {
        let cases = [
            (
                vec!["default-output", "game-bus", "firefox", "default-input"],
                vec![("default-output", false), ("firefox", false), ("speakers", true)],
            ),
            (
                vec!["game-bus", "firefox", "default-input"],
                vec![("firefox", false), ("speakers", true)],
            ),
            (vec!["speakers", "game-bus", "firefox", "default-input"], vec![("firefox", false)]),
        ];
        for (selected, expected) in cases {
            let (mut state, actions) = connected(CaptureStatus::Stopped);
            let sample = sample_settings();
            let mut defaults = sample.defaults.unwrap();
            defaults.capture.audio_source_ids = selected.iter().map(|id| (*id).into()).collect();
            state.defaults = Some(defaults);
            state.capabilities = sample.capabilities;
            state.audio_mode = state::AudioMode::Separate;

            state.set_audio_mode(state::AudioMode::AllPcAudio);
            assert_eq!(state.audio_mode, state::AudioMode::AllPcAudio);
            let mut changes = Vec::new();
            while let Ok(action) = actions.try_recv() {
                let Action::ChangeRecording(laqtah_contract::RecordingChange::AudioSource {
                    id,
                    enabled,
                }) = action
                else {
                    panic!("a layout switch only changes sources");
                };
                changes.push((id, enabled));
            }
            let changed: Vec<(&str, bool)> =
                changes.iter().map(|(id, enabled)| (id.as_str(), *enabled)).collect();
            assert_eq!(changed, expected);
            assert!(
                changes.iter().all(|(id, enabled)| {
                    !(*id == "default-input" || *id == "usb-mic") || *enabled
                }),
                "a layout switch must never disable a microphone"
            );
            assert!(
                changes
                    .iter()
                    .all(|(id, enabled)| { !(*id == "game-bus" || *id == "speakers") || *enabled }),
                "a layout switch must keep playback devices selected"
            );
        }
    }

    #[test]
    fn initial_audio_layout_is_derived_from_the_loaded_selection_once() {
        for (selected, expected) in [
            (vec!["default-output", "default-input"], state::AudioMode::AllPcAudio),
            (vec!["default-input"], state::AudioMode::AllPcAudio),
            (vec!["speakers", "game-bus", "default-input"], state::AudioMode::AllPcAudio),
            (vec!["speakers", "default-input"], state::AudioMode::Separate),
            (vec!["default-output", "game-bus", "default-input"], state::AudioMode::Separate),
            (vec!["game-bus", "default-input"], state::AudioMode::Separate),
            (vec!["firefox", "default-input"], state::AudioMode::Separate),
            (vec!["speakers", "game-bus", "firefox", "default-input"], state::AudioMode::Separate),
        ] {
            let (mut state, _actions) = connected(CaptureStatus::Stopped);
            let sample = sample_settings();
            let mut defaults = sample.defaults.unwrap();
            defaults.capture.audio_source_ids = selected.iter().map(|id| (*id).into()).collect();
            state.defaults = Some(defaults);
            let capabilities = sample.capabilities.unwrap();
            state.apply(state::Update::Capabilities(capabilities));
            assert_eq!(state.audio_mode, expected, "{selected:?}");
        }

        // Capabilities may arrive before the defaults; the derivation waits for both.
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        state.capabilities = sample.capabilities;
        let mut defaults = sample.defaults.unwrap();
        defaults.capture.audio_source_ids = vec!["firefox".into(), "default-input".into()];
        state.apply(state::Update::Defaults(defaults));
        assert_eq!(state.audio_mode, state::AudioMode::Separate);
    }

    #[test]
    fn a_capabilities_refresh_does_not_override_the_user_layout() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        let mut defaults = sample.defaults.unwrap();
        defaults.capture.audio_source_ids =
            vec!["default-output".into(), "firefox".into(), "default-input".into()];
        state.defaults = Some(defaults);
        let capabilities = sample.capabilities.unwrap();
        state.apply(state::Update::Capabilities(capabilities.clone()));
        assert_eq!(state.audio_mode, state::AudioMode::Separate);

        state.set_audio_mode(state::AudioMode::AllPcAudio);
        assert_eq!(state.audio_mode, state::AudioMode::AllPcAudio);
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::AudioSource {
                id: "default-output".into(),
                enabled: false,
            }))
        );
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::AudioSource {
                id: "firefox".into(),
                enabled: false,
            }))
        );
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::AudioSource {
                id: "speakers".into(),
                enabled: true,
            }))
        );
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::AudioSource {
                id: "game-bus".into(),
                enabled: true,
            }))
        );
        state.apply(state::Update::Capabilities(capabilities));
        assert_eq!(
            state.audio_mode,
            state::AudioMode::AllPcAudio,
            "the refresh must not reset the chosen layout"
        );
    }

    #[test]
    fn all_pc_audio_adds_a_newly_connected_playback_device_on_refresh() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        let mut defaults = sample.defaults.unwrap();
        defaults.capture.audio_source_ids =
            vec!["speakers".into(), "game-bus".into(), "default-input".into()];
        state.defaults = Some(defaults);
        let mut capabilities = sample.capabilities.unwrap();
        state.apply(state::Update::Capabilities(capabilities.clone()));
        assert_eq!(state.audio_mode, state::AudioMode::AllPcAudio);
        assert!(actions.try_recv().is_err());
        capabilities.audio_sources.push(laqtah_contract::AudioSource {
            id: "wasapi:output:headset".into(),
            label: "Headset".into(),
            kind: laqtah_contract::AudioSourceKind::Output,
        });
        state.apply(state::Update::Capabilities(capabilities));
        assert_eq!(state.audio_mode, state::AudioMode::AllPcAudio);
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::AudioSource {
                id: "wasapi:output:headset".into(),
                enabled: true,
            }))
        );
        assert!(actions.try_recv().is_err());
    }

    #[test]
    fn choosing_a_microphone_enables_only_that_source() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        let sample = sample_settings();
        let mut defaults = sample.defaults.unwrap();
        defaults.capture.audio_source_ids = vec!["default-input".into()];
        state.defaults = Some(defaults);
        state.capabilities = sample.capabilities;
        state.audio_mode = state::AudioMode::AllPcAudio;

        state.select_microphone("usb-mic".into());
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::AudioSource {
                id: "default-input".into(),
                enabled: false,
            }))
        );
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::AudioSource {
                id: "usb-mic".into(),
                enabled: true,
            }))
        );
        assert!(actions.try_recv().is_err());
        // Microphone choice is independent of the Audio layout.
        assert_eq!(state.audio_mode, state::AudioMode::AllPcAudio);
    }

    #[test]
    fn combined_mix_switch_sends_the_change() {
        rune::set_app_id("laqtah");
        let (bridge, actions) = Bridge::channel();
        let mut state = State::new(bridge, Startup::default(), None);
        let sample = sample_settings();
        state.view = state::View::Settings;
        state.capture = sample.capture;
        state.connection = Connection::Ready;
        state.defaults = sample.defaults;
        state.capabilities = sample.capabilities;
        let mut rt = Runtime::new(state, view::view, (1180.0, 1600.0), Env::new(true, 1.0));
        rt.frame(0.0);
        click(&mut rt, "settings-audio-nav");
        assert_eq!(actions.try_recv(), Ok(Action::RefreshCapabilities));
        assert!(!rt.state.defaults.as_ref().unwrap().capture.audio_mix_first);
        click(&mut rt, "settings-audio-combined-mix");
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::CompatibilityMix(true)))
        );
        assert!(actions.try_recv().is_err(), "one switch sends exactly one change");
    }

    #[test]
    fn audio_bitrate_select_sends_the_change() {
        rune::set_app_id("laqtah");
        let (bridge, actions) = Bridge::channel();
        let mut state = State::new(bridge, Startup::default(), None);
        let sample = sample_settings();
        state.view = state::View::Settings;
        state.capture = sample.capture;
        state.connection = Connection::Ready;
        state.defaults = sample.defaults;
        state.capabilities = sample.capabilities;
        let mut rt = Runtime::new(state, view::view, (1180.0, 1600.0), Env::new(true, 1.0));
        rt.frame(0.0);
        click(&mut rt, "settings-audio-nav");
        assert_eq!(actions.try_recv(), Ok(Action::RefreshCapabilities));
        assert_eq!(rt.state.defaults.as_ref().unwrap().capture.audio_bitrate_kbps, 160);
        click(&mut rt, "settings-audio-bitrate-trigger");
        assert!(rt.find("option3").is_some());
        click(&mut rt, "option4");
        assert_eq!(
            actions.try_recv(),
            Ok(Action::ChangeRecording(laqtah_contract::RecordingChange::AudioBitrate(192)))
        );
        assert!(actions.try_recv().is_err(), "one choice sends exactly one change");
    }

    #[test]
    fn saved_clips_can_open_in_the_viewer_while_the_recorder_is_offline() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.apply(state::Update::Offline("Recorder unavailable".into()));
        state.apply(state::Update::Clips(sample_clips()));
        let mut rt = Runtime::new(state, view::view, view::MIN_WINDOW, Env::new(true, 1.0));
        rt.frame(0.0);
        click(&mut rt, "clip-card-sample-0");
        assert_eq!(rt.state.view, state::View::Viewer);
        assert!(rt.state.viewer_media.is_some());
        assert!(actions.try_recv().is_err());
    }

    #[test]
    fn opening_a_clip_shows_its_details_before_requesting_editor_preparation() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Library;
        state.clips = sample_clips();
        state.clips_loaded = true;
        let clip_id = state.clips[0].clip_id.clone();
        let cache = rune::ImageCache::new(Arc::new(|| {}));
        let poster = cache.rgba(1, 1, vec![12, 76, 124, 255]);
        assert!(poster.wait().is_ok());
        state.thumbnails.insert(clip_id.clone(), poster);
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 2.0));
        rt.frame(0.0);
        click(&mut rt, &format!("clip-card-{clip_id}"));
        assert_eq!(rt.state.view, state::View::Viewer);
        assert_eq!(rt.state.selected_clip.as_deref(), Some(clip_id.as_str()));
        assert!(rt.find("clip-details").is_some());
        assert!(rt.find("viewer-native-video").is_some());
        assert!(rt.find("clip-grid").is_some(), "the library stays behind the viewer overlay");
        assert!(rt.find("viewer-audio-trigger").is_some(), "the toolbar owns the audio menu");
        assert!(rt.find("inspector-audio").is_none(), "the inspector stays facts-only");
        assert!(rt.state.prepared.is_none());
        assert_eq!(
            actions.try_recv(),
            Ok(Action::LoadClipEdits(clip_id.clone())),
            "the viewer loads saved trim edits without preparing audio yet"
        );
        assert!(
            actions.try_recv().is_err(),
            "opening the viewer does not extract playback audio before play"
        );
        assert!(!rt.state.playing(), "the viewer opens paused");
        click(&mut rt, "viewer-open-folder");
        assert_eq!(actions.try_recv(), Ok(Action::OpenFolder(sample_home().join("A Short Hike"))));
        click(&mut rt, "viewer-edit");
        assert_eq!(rt.state.view, state::View::Editor);
        assert_eq!(actions.try_recv(), Ok(Action::OpenClip(clip_id)));
    }

    #[test]
    fn standalone_drafts_render_as_library_cards_and_open_in_the_editor() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Library;
        state.clips = sample_clips();
        state.clips_loaded = true;
        state.drafts = sample_drafts(&state.clips);
        let mut rt = Runtime::new(state, view::view, (1180.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("clip-card-sample-0").is_some(), "source clips stay in the grid");
        assert!(rt.find("draft-card-sample-draft-0").is_some());
        assert!(rt.find("draft-picture-sample-draft-0").is_some());
        assert!(rt.find("draft-open-editor-sample-draft-0").is_some());

        click(&mut rt, "draft-delete-sample-draft-1");
        click(&mut rt, "draft-delete-confirm-sample-draft-1");
        assert!(rt.find("draft-card-sample-draft-1").is_none());
        assert_eq!(rt.state.drafts.len(), 1);

        click(&mut rt, "draft-open-editor-sample-draft-0");
        assert_eq!(rt.state.view, state::View::Editor);
        assert_eq!(rt.state.active_draft_id.as_deref(), Some("sample-draft-0"));
        assert_eq!(actions.try_recv(), Ok(Action::OpenClip("sample-0".into())));
    }

    #[test]
    fn deleting_a_draft_moves_it_to_trash_and_undo_restores_it() {
        let root = std::env::temp_dir()
            .join(format!("laqtah-ui-draft-undo-{}", laqtah_storage::storage::new_clip_id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut state = sample_library();
        state.library.as_mut().unwrap().root = root.to_string_lossy().into_owned();
        let draft = sample_drafts(&state.clips).into_iter().next().expect("sample draft");
        laqtah_media::edits::save_draft(&root, &draft).unwrap();
        state.drafts = vec![draft.clone()];
        let mut rt = Runtime::new(state, view::view, (1180.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);

        click(&mut rt, &format!("draft-delete-{}", draft.draft_id));
        click(&mut rt, &format!("draft-delete-confirm-{}", draft.draft_id));
        assert!(rt.state.drafts.is_empty());
        assert!(laqtah_media::edits::list_drafts(&root).is_empty());
        assert!(
            rt.state.notice.as_ref().is_some_and(|notice| notice.message.contains("deleted")),
            "deleting a draft shows a notice"
        );
        assert!(rt.find("notice-undo").is_some(), "the draft notice offers undo");

        click(&mut rt, "notice-undo");
        assert_eq!(rt.state.drafts, vec![draft.clone()], "undo restores the draft card");
        assert_eq!(laqtah_media::edits::list_drafts(&root), vec![draft]);
        assert!(rt.state.notice.as_ref().is_some_and(|notice| notice.message.contains("restored")));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn starting_viewer_playback_prepares_track_audio_once() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.clips = sample_clips();
        state.clips_loaded = true;
        state.open_viewer("sample-0".into());
        assert_eq!(actions.try_recv(), Ok(Action::LoadClipEdits("sample-0".into())));
        assert!(actions.try_recv().is_err(), "opening alone does not extract audio");

        state.toggle_play();
        assert_eq!(
            actions.try_recv(),
            Ok(Action::PrepareViewerPlayback("sample-0".into())),
            "the first play prepares the viewer's cached playback tracks"
        );
        state.toggle_play();
        state.toggle_play();
        assert!(actions.try_recv().is_err(), "one preparation per opened clip");
    }

    #[test]
    fn viewer_audio_mutes_tracks_and_persists_without_trim() {
        let root = std::env::temp_dir()
            .join(format!("laqtah-viewer-audio-{}", laqtah_storage::storage::new_clip_id()));
        let folder = root.join("A Short Hike");
        std::fs::create_dir_all(&folder).unwrap();
        let video = folder.join("clip.mp4");
        std::fs::write(&video, b"video bytes").unwrap();
        laqtah_media::catalog::Catalog::default().save(&root).unwrap();

        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.clips = sample_clips();
        state.clips_loaded = true;
        let clip = &mut state.clips[0];
        clip.path = video.to_string_lossy().into_owned();
        clip.audio_labels = vec!["Game".into(), "Microphone".into()];
        let clip_id = clip.clip_id.clone();
        state.selected_clip = Some(clip_id.clone());
        state.view = state::View::Viewer;
        let prepared = sample_prepared(&state.clips[0]);
        let edits = laqtah_media::edits::initial(&prepared);
        assert!(state.apply(state::Update::ClipEdits { clip_id: clip_id.clone(), edits }));
        state.set_viewer_trim(1.0, 4.0);

        let mut rt = Runtime::new(state, view::view, (1180.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("viewer-audio-trigger").is_some());
        assert!(rt.find("viewer-audio-menu").is_none());
        assert!(rt.find("viewer-track-mute-1").is_none());
        click(&mut rt, "viewer-audio-trigger");
        assert!(rt.state.viewer_audio_menu);
        assert!(rt.find("viewer-audio-menu").is_some());
        assert!(rt.find("viewer-waveform-toggle").is_none());
        assert!(rt.find("viewer-track-mute-1").is_some());
        assert!(rt.find("viewer-track-mute-2").is_some());
        assert!(rt.find("viewer-waveform-track-1").is_some());
        assert!(rt.find("viewer-waveform-track-2").is_some());
        assert!(rt.find("viewer-track-volume-1").is_some());
        assert!(rt.find("viewer-track-volume-2").is_some());
        assert!(rt.find("viewer-audio-hint").is_none());
        assert!(rt.find("viewer-audio-error").is_none());

        click(&mut rt, "viewer-track-mute-1");
        assert!(rt.state.edits.as_ref().unwrap().tracks[0].muted);
        assert_eq!(
            rt.state.edits.as_ref().unwrap().trim_start,
            1.0,
            "the pending trim stays in memory"
        );
        assert!(actions.try_recv().is_err(), "saving the edit model needs no controller action");
        let saved = laqtah_media::edits::load_for(&video, &clip_id, 48.0, &[1, 2]);
        assert!(saved.tracks[0].muted, "the mute is saved in the clip's edit model");
        assert_eq!(saved.trim_start, 0.0, "uncommitted trim is not persisted by a mute");
        assert_eq!(saved.trim_end, 48.0);

        click(&mut rt, "viewer-track-mute-1");
        assert!(!rt.state.edits.as_ref().unwrap().tracks[0].muted);
        let saved = laqtah_media::edits::load_for(&video, &clip_id, 48.0, &[1, 2]);
        assert!(!saved.tracks[0].muted);
        assert_eq!(saved.trim_start, 0.0);
        assert!(rt.state.viewer_audio_menu, "the dropdown stays open for more mutes");
        rt.key(rune::KeyEvent { key: rune::Key::Escape, mods: Default::default() });
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.viewer_audio_menu, "Escape closes the dropdown first");
        assert_eq!(rt.state.view, state::View::Viewer, "the viewer stays open");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_wide_inspector_shows_a_read_only_filename_as_name() {
        let mut state = sample_viewer();
        state.clips[0].title = None;
        let mut rt = Runtime::new(state, view::view, (1180.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("viewer-details-scroll").is_some(), "the right inspector is open");
        assert!(rt.find("inspector-name").is_some(), "NAME is a fact in the right inspector");
        assert!(rt.find("inspector-game").is_some(), "GAME is a fact in the right inspector");
        assert!(rt.find("clip-name-input").is_none(), "the name is not editable");
        assert!(rt.find("rename-clip").is_none(), "there is no rename control");
        assert!(rt.find("clip-title").is_some(), "the filename is shown as the clip name");
        let texts =
            rt.elements().into_iter().filter_map(|element| element.text).collect::<Vec<_>>();
        assert!(
            texts.iter().any(|text| text == "Laqtah 2026-11-11 21-14"),
            "the filename stem is the visible name: {texts:?}"
        );
    }

    #[test]
    fn clicking_the_game_in_the_viewer_filters_the_library() {
        let mut state = sample_viewer();
        state.clips[1].game = Some("Other game".into());
        let mut rt = Runtime::new(state, view::view, (1180.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        click(&mut rt, "viewer-filter-game");
        assert_eq!(rt.state.view, state::View::Library);
        assert_eq!(rt.state.library_game_filter, state::GameFilter::Game("A Short Hike".into()));
        assert!(rt.state.library_search.text.is_empty());
        assert!(!rt.state.library_favorites);
        assert!(rt.find("clip-card-sample-0").is_some());
        assert!(rt.find("clip-card-sample-1").is_none());
        assert!(rt.find("clip-card-sample-2").is_some());
    }

    #[test]
    fn deleting_from_the_viewer_asks_first_and_returns_to_the_library() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.clips = sample_clips();
        state.clips_loaded = true;
        state.selected_clip = Some("sample-0".into());
        state.view = state::View::Viewer;
        let mut rt = Runtime::new(state, view::view, (1180.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        click(&mut rt, "viewer-delete");
        assert!(rt.state.viewer_delete_confirm);
        assert!(rt.find("viewer-delete-confirm").is_some());
        click(&mut rt, "viewer-delete-cancel");
        assert!(!rt.state.viewer_delete_confirm);
        assert!(actions.try_recv().is_err(), "cancel does not delete");
        click(&mut rt, "viewer-delete");
        click(&mut rt, "viewer-delete-confirm");
        assert_eq!(actions.try_recv(), Ok(Action::DeleteClip("sample-0".into())));
        assert!(rt.state.apply(state::Update::ClipDeleted { clip_id: "sample-0".into() }));
        rt.invalidate();
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.view, state::View::Library);
        assert!(rt.state.clips.iter().all(|clip| clip.clip_id != "sample-0"));
        let notice = rt.state.notice.as_ref().expect("delete notice");
        assert!(notice.message.contains("deleted"));
        assert!(notice.actions.iter().any(
            |action| matches!(action, state::NoticeAction::RestoreClip(id) if id == "sample-0")
        ));
        assert!(rt.find("notice-undo").is_some(), "the delete notice offers undo");
        click(&mut rt, "notice-undo");
        assert_eq!(actions.try_recv(), Ok(Action::RestoreClip("sample-0".into())));
        assert!(rt.state.notice.is_none(), "sending undo clears the old notice");

        assert!(rt.state.apply(state::Update::ClipRestored { clip: sample_clips()[0].clone() }));
        rt.invalidate();
        rt.frame(1.0 / 60.0);
        assert!(rt.state.clips.iter().any(|clip| clip.clip_id == "sample-0"));
        assert!(rt.state.notice.as_ref().is_some_and(|notice| notice.message.contains("restored")));
    }

    #[test]
    fn library_search_matches_the_visible_name_and_opens_the_viewer() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.clips = sample_clips();
        state.clips_loaded = true;
        let mut rt = Runtime::new(state, view::view, view::MIN_WINDOW, Env::new(true, 1.0));
        rt.frame(0.0);
        click(&mut rt, "library-search");
        rt.key(rune::KeyEvent { key: rune::Key::Text("21-14".into()), mods: Default::default() });
        rt.frame(1.0 / 60.0);
        assert!(rt.find("clip-card-sample-0").is_some());
        assert!(rt.find("clip-card-sample-1").is_none());

        click(&mut rt, "clip-card-sample-0");
        assert_eq!(actions.try_recv(), Ok(Action::LoadClipEdits("sample-0".into())));
        rt.frame(1.0 / 60.0);
        assert!(rt.find("clip-viewer").is_some());
        assert!(rt.find("rename-clip").is_none(), "the viewer does not edit clip names");
    }

    #[test]
    fn viewer_volume_zero_mutes_and_raising_volume_unmutes() {
        let mut state = sample_viewer();
        state.set_viewer_volume(0);
        assert!(state.preview_muted, "zero volume shows the muted icon");
        state.toggle_preview_mute();
        assert!(!state.preview_muted, "unmuting restores sound");
        assert_eq!(state.viewer_volume, 100);
        state.set_viewer_volume(40);
        assert!(!state.preview_muted);
        state.toggle_preview_mute();
        assert!(state.preview_muted);
        assert_eq!(state.viewer_volume, 40, "muting keeps the previous volume");
        state.set_viewer_volume(20);
        assert!(!state.preview_muted, "raising the slider unmutes");
        assert_eq!(state.viewer_volume, 20);
    }

    #[test]
    fn the_compact_and_wide_viewers_keep_the_name_read_only() {
        for size in [(1180.0, 900.0), (760.0, 520.0)] {
            let mut state = sample_viewer();
            if size.0 < 1000.0 {
                state.viewer_details = true;
            }
            let mut rt = Runtime::new(state, view::view, size, Env::new(true, 1.0));
            rt.frame(0.0);
            assert!(rt.find("clip-name-input").is_none());
            assert!(rt.find("rename-clip").is_none());
            assert!(rt.find("clip-title").is_some());
        }
    }

    #[test]
    fn a_viewer_error_notice_is_shown_and_clears_when_leaving_the_viewer() {
        let mut rt =
            Runtime::new(sample_viewer(), view::view, (1180.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("viewer-notice").is_none());

        rt.state.apply(state::Update::Error("Could not delete the clip.".into()));
        rt.invalidate();
        rt.frame(1.0 / 60.0);
        assert!(rt.state.notice.as_ref().is_some_and(|notice| notice.error));
        assert!(rt.find("viewer-notice").is_some(), "errors are visible inside the viewer");

        click(&mut rt, "viewer-back");
        assert_eq!(rt.state.view, state::View::Library);
        assert!(rt.state.notice.is_none(), "leaving the viewer clears its notice");
        assert!(rt.find("viewer-notice").is_none());
    }

    #[test]
    fn compact_viewer_toggles_details_and_returns_to_the_grid() {
        let mut rt = Runtime::new(sample_viewer(), view::view, (760.0, 520.0), Env::new(true, 1.0));
        for _ in 0..5 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.find("clip-details").is_none());
        assert!(rt.find("viewer-player-controls").is_some());
        assert!(rt.find("viewer-fullscreen").is_some());
        click(&mut rt, "viewer-toggle-details");
        assert!(rt.state.viewer_details);
        assert!(rt.state.selected().is_some());
        click(&mut rt, "viewer-toggle-details");
        assert!(!rt.state.viewer_details);
        click(&mut rt, "viewer-back");
        assert_eq!(rt.state.view, state::View::Library);
        assert!(rt.state.selected().is_none());
    }

    #[test]
    fn the_viewer_overlays_the_library_and_escape_returns_to_it() {
        let mut rt =
            Runtime::new(sample_viewer(), view::view, (1920.0, 1000.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("viewer-overlay").is_some());
        assert!(rt.find("clip-grid").is_some(), "the library stays mounted behind");
        let (workspace, _) = rt.presented("workspace").unwrap();
        let (viewer, _) = rt.presented("viewer-panel").unwrap();
        assert_eq!(viewer, workspace, "the transparent stage spans the workspace");
        let (details, _) = rt.presented("viewer-details-scroll").unwrap();
        assert!((details[0] + details[2] - viewer[0] - viewer[2]).abs() < 1.0);
        rt.key(rune::KeyEvent { key: rune::Key::Escape, mods: Default::default() });
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.view, state::View::Library);
        assert!(rt.find("clip-viewer").is_none());
    }

    #[test]
    fn clicking_empty_viewer_space_closes_the_viewer_but_the_card_and_inspector_do_not() {
        let mut rt =
            Runtime::new(sample_viewer(), view::view, (1180.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let (card, _) = rt.presented("viewer-card").unwrap();
        let (cx, cy) = (card[0] + card[2] / 2.0, card[1] + card[3] / 2.0);
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.view, state::View::Viewer, "clicking the video card must not close");
        let (details, _) = rt.presented("viewer-details-scroll").unwrap();
        let (ix, iy) = (details[0] + details[2] / 2.0, details[1] + details[3] * 0.6);
        rt.pointer_down(ix, iy);
        rt.pointer_up(ix, iy);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.view,
            state::View::Viewer,
            "clicking the facts inspector must not close"
        );
        let (stage, _) = rt.presented("viewer-stage").unwrap();
        let (ex, ey) = (stage[0] + 6.0, stage[1] + stage[3] / 2.0);
        assert!(
            ex < card[0] || ex > card[0] + card[2] || ey < card[1] || ey > card[1] + card[3],
            "the empty click point must sit outside the clip card"
        );
        rt.pointer_down(ex, ey);
        rt.pointer_up(ex, ey);
        for _ in 0..5 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.state.view, state::View::Library, "empty stage space closes the viewer");
        assert!(rt.state.selected().is_none());
        assert!(rt.find("clip-viewer").is_none());
    }

    #[cfg_attr(
        windows,
        ignore = "Windows runtime is not validated; preview decoding needs a real Windows pass"
    )]
    #[test]
    fn viewer_scrubs_a_saved_video_and_returns_to_the_library() {
        const FRAME_TIME: f64 = 1.0 / 60.0;
        let path = std::env::temp_dir()
            .join(format!("laqtah-timeline-{}.mp4", laqtah_media::library::new_clip_id()));
        let generated = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=30"])
            .args(["-t", "4", "-c:v", "mpeg4"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(generated.status.success(), "{}", String::from_utf8_lossy(&generated.stderr));

        let mut state = sample_viewer();
        let clip = &mut state.clips[0];
        clip.path = path.to_string_lossy().into_owned();
        clip.duration_seconds = 4.0;
        clip.width = 320;
        clip.height = 180;
        clip.audio_labels.clear();
        state.retry_viewer();
        assert!(state.viewer_media.is_some(), "the native viewer player starts");
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 1.0));
        let render_until = |rt: &mut Runtime<State>, ready: fn(&Runtime<State>) -> bool| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            let mut clock = 0.0;
            while std::time::Instant::now() < deadline {
                if rt.state.tick(clock) {
                    rt.invalidate();
                }
                rt.frame(FRAME_TIME);
                if ready(rt) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
                clock += FRAME_TIME;
            }
            panic!(
                "preview did not reach the expected state: native={:?} view={:?} player={:?}",
                rt.find("viewer-native-video"),
                rt.state.view,
                rt.state.viewer_media.as_ref().map(|player| player.state())
            );
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while std::time::Instant::now() < deadline {
            if rt.state.tick(0.0) {
                rt.invalidate();
            }
            rt.frame(FRAME_TIME);
            if rt.state.viewer_media.as_ref().is_some_and(|player| {
                matches!(
                    player.state(),
                    rune::PlayerState::Ready
                        | rune::PlayerState::Playing
                        | rune::PlayerState::Ended
                )
            }) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            rt.state.viewer_media.as_ref().is_some_and(|player| {
                matches!(
                    player.state(),
                    rune::PlayerState::Ready
                        | rune::PlayerState::Playing
                        | rune::PlayerState::Ended
                )
            }),
            "the native player reaches a ready state"
        );
        assert!(rt.find("viewer-timeline-ruler").is_some(), "the timeline ruler is always shown");
        assert!(rt.find("viewer-frames").is_some(), "the seamless filmstrip is back");
        assert!(rt.find("timeline-frame-7").is_some(), "all filmstrip slots are drawn");
        rt.invalidate();
        rt.frame(FRAME_TIME);
        let (picture, _) = rt.presented("preview-picture").unwrap();
        let (controls, _) = rt.presented("viewer-player-controls").unwrap();
        assert!(controls[0] >= picture[0] - 1.0);
        assert!(controls[0] + controls[2] <= picture[0] + picture[2] + 1.0);
        assert!(controls[1] >= picture[1] - 1.0);
        assert!(controls[1] + controls[3] <= picture[1] + picture[3] + 1.0);
        assert!(rt.find("viewer-trim-panel").is_some(), "trim bar has its own panel");
        assert!((picture[2] / picture[3] - 16.0 / 9.0).abs() < 0.02);

        let ([x, y, w, h], _) = rt.presented("viewer-seek").unwrap();
        rt.pointer_down(x + w / 4.0, y + h / 2.0);
        rt.pointer_up(x + w / 4.0, y + h / 2.0);
        render_until(&mut rt, |rt| (rt.state.playhead() - 1.0).abs() < 0.02);

        let ([x, y, w, h], _) = rt.presented("viewer-timeline").unwrap();
        let y = y + h / 2.0;
        rt.pointer_down(x + w / 4.0, y);
        rt.pointer_move(x + w / 2.0, y);
        rt.frame(FRAME_TIME);
        assert!((rt.state.viewer_scrub.unwrap() - 2.0).abs() < 0.02);
        rt.pointer_up(x + w / 2.0, y);
        render_until(&mut rt, |rt| (rt.state.playhead() - 2.0).abs() < 0.02);

        // Grabbing a trim handle must stay a trim drag after the handle moves under the pointer.
        // Before, the kind was recomputed on every move, so the original press point stopped
        // matching the moved handle and the rest of the drag became a seek.
        let prepared = sample_prepared(&rt.state.clips[0]);
        rt.state.edits = Some(laqtah_media::edits::initial(&prepared));
        rt.state.prepared = Some(prepared);
        rt.state.set_viewer_trim(0.5, 3.5);
        rt.invalidate();
        rt.frame(FRAME_TIME);
        let (lane, _) = rt.presented("viewer-timeline-lane").unwrap();
        let ([hx, hy, hw, hh], _) = rt.presented("viewer-trim-start").unwrap();
        let (hx, hy) = (hx + hw / 2.0, hy + hh / 2.0);
        let expected = 0.5 + 220.0 / f64::from(lane[2]) * 4.0;
        rt.pointer_down(hx, hy);
        rt.pointer_move(hx + 80.0, hy);
        rt.frame(FRAME_TIME);
        assert!(rt.find("viewer-player-controls").is_none(), "the transport hides while trimming");
        assert!(rt.find("viewer-edit").is_none(), "the edit actions hide while trimming");
        assert!(rt.find("viewer-trim-end").is_none(), "only the dragged handle stays");
        assert!(rt.find("viewer-trim-time").is_some(), "the edge time stays visible");
        // Forward, overshoot, and back: the edge must follow the pointer from its press-time
        // value, not keep adding the cumulative travel or drift while the pointer rests.
        rt.pointer_move(hx + 260.0, hy);
        rt.frame(FRAME_TIME);
        rt.pointer_move(hx + 220.0, hy);
        rt.frame(FRAME_TIME);
        rt.pointer_move(hx + 220.0, hy);
        rt.frame(FRAME_TIME);
        rt.pointer_up(hx + 220.0, hy);
        rt.frame(FRAME_TIME);
        assert!(rt.find("viewer-player-controls").is_some(), "the transport returns");
        assert!(rt.find("viewer-edit").is_some(), "the edit actions return");
        assert!(rt.find("viewer-trim-end").is_some(), "both handles return");
        assert!(rt.find("viewer-trim-time").is_none(), "the edge time hides");
        let trimmed = rt.state.edits.as_ref().unwrap().trim_start;
        assert!(
            (trimmed - expected).abs() < 0.2,
            "the trim start follows the pointer without running away: {trimmed} vs {expected}"
        );
        assert!(
            (rt.state.playhead() - trimmed).abs() < 0.2,
            "the playhead stops on the trimmed frame"
        );
        assert_eq!(
            rt.presented_focus_key(),
            Some("viewer-trim-start"),
            "the trim handle keeps focus instead of handing it to the timer"
        );
        let before_key = trimmed;
        rt.key(rune::KeyEvent { key: rune::Key::Right, mods: Default::default() });
        rt.frame(FRAME_TIME);
        let stepped = rt.state.edits.as_ref().unwrap().trim_start;
        assert!(
            (stepped - (before_key + 0.1)).abs() < 0.11,
            "arrows step the focused trim handle once"
        );
        assert!(
            (rt.state.playhead() - stepped).abs() < 0.2,
            "the playhead follows the keyboard trim edge"
        );

        // Playback and seeking stay inside the trimmed range.
        rt.state.set_viewer_trim(2.0, 2.4);
        rt.state.seek(0.0);
        assert!((rt.state.playhead() - 2.0).abs() < 0.1, "seeking clamps to the in point");
        rt.state.seek(5.0);
        assert!((rt.state.playhead() - 2.4).abs() < 0.1, "seeking clamps to the out point");
        rt.state.toggle_play();
        assert!((rt.state.playhead() - 2.0).abs() < 0.1, "play restarts from the in point");
        assert!(rt.state.viewer_media.as_ref().unwrap().is_playing());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut clock = 0.0;
        while rt.state.viewer_media.as_ref().unwrap().is_playing()
            && std::time::Instant::now() < deadline
        {
            if rt.state.tick(clock) {
                rt.invalidate();
            }
            rt.frame(FRAME_TIME);
            std::thread::sleep(std::time::Duration::from_millis(10));
            clock += FRAME_TIME;
        }
        assert!(
            !rt.state.viewer_media.as_ref().unwrap().is_playing(),
            "playback stops at the out point"
        );
        assert!(
            rt.state.viewer_media.as_ref().unwrap().time() <= 2.5,
            "playback does not run past the trim"
        );

        let playhead_before_fullscreen = rt.state.playhead();
        click(&mut rt, "viewer-fullscreen");
        assert!(rt.state.viewer_fullscreen);
        assert!(rt.find("viewer-details-scroll").is_none());
        let (bounds, _) = rt.presented("fullscreen-player").unwrap();
        assert_eq!(bounds, [0.0, 0.0, 1180.0, 760.0]);
        let (picture, _) = rt.presented("preview-picture").unwrap();
        assert!(picture[2] > bounds[2] * 0.9, "fullscreen picture fills the width");
        assert!(picture[3] > bounds[3] * 0.8, "fullscreen picture fills the height");
        assert!(rt.find("viewer-native-video").is_some());
        rt.key(rune::KeyEvent { key: rune::Key::Escape, mods: Default::default() });
        rt.frame(FRAME_TIME);
        assert!(!rt.state.viewer_fullscreen);
        assert_eq!(rt.state.view, state::View::Viewer);
        assert!((rt.state.playhead() - playhead_before_fullscreen).abs() < 0.25);
        assert!(rt.find("viewer-details-scroll").is_some());

        rt.key(rune::KeyEvent { key: rune::Key::Escape, mods: Default::default() });
        rt.frame(FRAME_TIME);
        assert_eq!(rt.state.view, state::View::Library);

        drop(rt);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn viewer_arrows_follow_the_filtered_library_order() {
        let mut state = sample_viewer();
        state.clips[1].game = Some("Different game".into());
        state.library_search = rune::TextEdit::new("A Short Hike");
        let mut rt = Runtime::new(state, view::view, view::MIN_WINDOW, Env::new(true, 1.0));
        rt.frame(0.0);
        click(&mut rt, "viewer-previous");
        assert_eq!(rt.state.selected_clip.as_deref(), Some("sample-0"));
        click(&mut rt, "viewer-next");
        assert_eq!(rt.state.selected_clip.as_deref(), Some("sample-2"));
        assert!(!rt.state.playing());
        click(&mut rt, "viewer-next");
        assert_eq!(rt.state.selected_clip.as_deref(), Some("sample-2"));
        click(&mut rt, "viewer-previous");
        assert_eq!(rt.state.selected_clip.as_deref(), Some("sample-0"));
    }

    #[test]
    fn viewer_arrows_follow_the_chosen_sort_inside_date_sections() {
        let mut state = sample_viewer();
        // Two clips today and one yesterday: date sections stay newest-first even with the
        // Oldest sort, and the sort only reorders clips inside Today.
        state.clips[0].created_at_unix = local_days_ago(0, 12);
        state.clips[1].created_at_unix = local_days_ago(0, 10);
        state.clips[2].created_at_unix = local_days_ago(1, 12);
        state.library_sort = state::LibrarySort::Oldest;
        let mut rt = Runtime::new(state, view::view, view::MIN_WINDOW, Env::new(true, 1.0));
        rt.frame(0.0);
        // Oldest order is the older clip today, the newer clip today, then yesterday's clip.
        click(&mut rt, "viewer-previous");
        assert_eq!(rt.state.selected_clip.as_deref(), Some("sample-1"));
        click(&mut rt, "viewer-next");
        assert_eq!(rt.state.selected_clip.as_deref(), Some("sample-0"));
        click(&mut rt, "viewer-next");
        assert_eq!(rt.state.selected_clip.as_deref(), Some("sample-2"));
        click(&mut rt, "viewer-previous");
        assert_eq!(rt.state.selected_clip.as_deref(), Some("sample-0"));
    }

    #[test]
    fn library_cards_align_even_with_long_names_and_an_incomplete_row() {
        let mut state = sample_library();
        let mut long = state.clips[0].clone();
        long.clip_id = "long".into();
        long.title = Some("Long recording title ".repeat(20));
        // Older than the samples, so Newest keeps the long card last in this layout test.
        long.created_at_unix = 0;
        state.clips.push(long);
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let (first, _) = rt.presented("clip-card-sample-0").unwrap();
        let (second, _) = rt.presented("clip-card-sample-1").unwrap();
        let (last, _) = rt.presented("clip-card-long").unwrap();
        let (picture, _) = rt.presented("clip-picture-long").unwrap();
        assert!((first[2] - second[2]).abs() < 1.0);
        assert!((first[2] - last[2]).abs() < 1.0);
        assert!((first[0] - last[0]).abs() < 1.0);
        assert!((picture[2] * 9.0 / 16.0 - picture[3]).abs() < 1.0, "{picture:?}");
        let (badge, _) = rt.presented("clip-duration-long").unwrap();
        let (_, text_y) = rt.find("clip-duration-long/time").unwrap();
        assert!((picture[0] + picture[2] - badge[0] - badge[2] - 6.0).abs() < 1.0);
        assert!((picture[1] + picture[3] - badge[1] - badge[3] - 6.0).abs() < 1.0);
        assert!((badge[1] + badge[3] / 2.0 - text_y).abs() < 1.0);
    }

    #[test]
    fn back_from_the_viewer_restores_library_scroll() {
        let mut state = sample_library();
        let template = state.clips[0].clone();
        state.clips = (0..24)
            .map(|index| ClipSummary { clip_id: format!("scroll-{index}"), ..template.clone() })
            .collect();
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let (x, y) = rt.find("clip-grid").unwrap();
        rt.wheel(x, y, -310.0);
        for _ in 0..90 {
            rt.frame(1.0 / 60.0);
        }
        let offset = rt.state.library_scroll.get();
        assert!(offset > 0.0);
        click(&mut rt, "clip-card-scroll-6");
        rt.frame(1.0 / 60.0);
        click(&mut rt, "viewer-back");
        assert_eq!(rt.state.view, state::View::Library);
        assert!((rt.state.library_scroll.get() - offset).abs() < 1.0);
    }

    #[test]
    fn linux_draws_its_own_title_bar_and_other_platforms_keep_the_system_frame() {
        assert_eq!(
            window_options().borderless,
            cfg!(target_os = "linux"),
            "Linux draws the title bar and resize grips itself; macOS and Windows keep the system frame"
        );
    }

    #[test]
    fn a_prepared_clip_opens_the_preview_and_its_tracks() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        let prepared = laqtah_contract::PreparedClip {
            clip_id: "clip-1".into(),
            path: "/nonexistent/clip.mp4".into(),
            duration_seconds: 12.0,
            width: 1920,
            height: 1080,
            tracks: vec![laqtah_contract::PreparedTrack {
                stream_index: 1,
                label: "Microphone".into(),
                audio_path: "/nonexistent/clip.wav".into(),
                duration_seconds: 12.0,
                min: Vec::new(),
                max: Vec::new(),
                rms: Vec::new(),
            }],
        };
        state.selected_clip = Some(prepared.clip_id.clone());
        state.view = state::View::Editor;
        assert!(state.apply(state::Update::Prepared(prepared.clone())));
        assert!(state.preview.is_some());
        assert_eq!(state.prepared.as_ref().map(|clip| clip.tracks.len()), Some(1));
        state.show(state::View::Library);
        assert!(state.preview.is_none());
        assert!(!state.apply(state::Update::Prepared(prepared)));
    }

    #[test]
    fn the_viewer_trims_on_the_seamless_filmstrip_without_a_second_row() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.clips = sample_clips();
        state.clips_loaded = true;
        state.selected_clip = Some("sample-0".into());
        state.view = state::View::Viewer;
        let prepared = sample_prepared(&state.clips[0]);
        assert!(state.apply(state::Update::ClipEdits {
            clip_id: "sample-0".into(),
            edits: laqtah_media::edits::initial(&prepared),
        }));

        let mut rt = Runtime::new(state, view::view, (1180.0, 900.0), Env::new(true, 2.0));
        rt.poll = Some(|state, clock, _tx| state.tick(clock));
        rt.frame(0.0);
        assert!(rt.find("viewer-seek").is_some());
        assert!(rt.find("viewer-player-controls").is_some());
        assert!(rt.find("viewer-edit").is_some());
        assert!(rt.find("viewer-trim-start").is_some());
        assert!(rt.find("viewer-trim-end").is_some());
        assert!(rt.find("viewer-trim-row").is_none(), "trim stays in the filmstrip lane");
        assert!(rt.find("viewer-timeline-ruler").is_some());
        assert!(rt.find("viewer-frames").is_some());
        assert!(rt.find("timeline-frame-0").is_some());
        assert!(rt.find("viewer-save-edits").is_none());

        assert!(rt.state.edits.is_some(), "edits are loaded");
        assert!(rt.state.prepared.is_none(), "the viewer does not prepare editor tracks");
        rt.state.set_viewer_trim(1.0, 3.0);
        assert!(rt.state.viewer_trim_dirty, "trim marks the edit dirty immediately");
        rt.invalidate();
        rt.frame(0.0);
        assert!(rt.state.viewer_trim_dirty);
        let texts =
            rt.elements().into_iter().filter_map(|element| element.text).collect::<Vec<_>>();
        assert!(
            texts.iter().any(|text| text == "0:00 / 0:02"),
            "video clock is relative to the trim start: {texts:?}"
        );
        assert!(
            !texts.iter().any(|text| text.contains("selected") || text.contains("kept")),
            "no selected/kept labels: {texts:?}"
        );
        assert!(rt.find("viewer-save-edits").is_some());
        click(&mut rt, "viewer-save-edits");
        assert!(rt.state.viewer_save_dialog, "Save trim opens the save dialog");
        assert!(rt.state.viewer_trim_dirty, "opening the dialog does not save yet");
        rt.frame(0.0);
        assert!(rt.find("viewer-save-update").is_some());
        assert!(rt.find("viewer-save-new").is_some());
        assert!(rt.find("viewer-save-cancel").is_some());
        click(&mut rt, "viewer-save-update");
        assert!(!rt.state.viewer_save_dialog);
        assert_eq!(rt.state.viewer_update_progress, Some(0.0));
        assert!(rt.state.viewer_trim_dirty, "the update waits for the rewrite");
        let Action::UpdateClipTrim(edits) = actions.try_recv().expect("update request") else {
            panic!("expected an UpdateClipTrim action");
        };
        assert_eq!((edits.trim_start, edits.trim_end), (1.0, 3.0));
        rt.invalidate();
        rt.frame(0.0);
        assert!(rt.find("viewer-update-progress").is_some());
        assert!(rt.state.apply(state::Update::ClipUpdateProgress(0.5)));
        assert_eq!(rt.state.viewer_update_progress, Some(0.5));
        let mut updated = rt.state.clips[0].clone();
        updated.duration_seconds = 2.0;
        assert!(rt.state.apply(state::Update::ClipUpdateFinished {
            result: Ok(updated),
            toast_until: Some(3.0),
        }));
        assert!(rt.state.viewer_update_progress.is_none());
        assert!(!rt.state.viewer_trim_dirty);
        assert_eq!(rt.state.clips[0].duration_seconds, 2.0);
        assert!(
            rt.state
                .toast
                .as_ref()
                .is_some_and(|toast| toast.message == "Clip updated" && !toast.error)
        );
        rt.invalidate();
        rt.frame(0.0);
        assert!(rt.find("viewer-update-progress").is_none());
        assert_eq!(actions.try_recv(), Ok(Action::LoadClipEdits("sample-0".into())));
        for _ in 0..7 {
            rt.frame(0.5);
        }
        assert!(rt.state.toast.is_none());
        assert!(rt.find("app-toast").is_none());
    }

    #[test]
    fn viewer_save_dialog_can_cancel_or_save_a_trimmed_copy_as_a_new_clip() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.clips = sample_clips();
        state.clips_loaded = true;
        state.selected_clip = Some("sample-0".into());
        state.view = state::View::Viewer;
        let prepared = sample_prepared(&state.clips[0]);
        assert!(state.apply(state::Update::ClipEdits {
            clip_id: "sample-0".into(),
            edits: laqtah_media::edits::initial(&prepared),
        }));
        state.set_viewer_trim(1.0, 3.0);

        let mut rt = Runtime::new(state, view::view, (1180.0, 900.0), Env::new(true, 2.0));
        rt.poll = Some(|state, clock, _tx| state.tick(clock));
        rt.frame(0.0);
        click(&mut rt, "viewer-save-edits");
        click(&mut rt, "viewer-save-cancel");
        assert!(!rt.state.viewer_save_dialog);
        assert!(rt.state.viewer_trim_dirty, "cancel keeps the unsaved trim");
        assert!(actions.try_recv().is_err(), "cancel sends no command");

        click(&mut rt, "viewer-save-edits");
        click(&mut rt, "viewer-save-new");
        assert!(!rt.state.viewer_save_dialog);
        assert_eq!(rt.state.viewer_copy_progress, Some(0.0));
        let Action::SaveClipCopy(edits) = actions.try_recv().expect("copy request") else {
            panic!("expected a SaveClipCopy action");
        };
        assert_eq!((edits.trim_start, edits.trim_end), (1.0, 3.0));
        rt.invalidate();
        rt.frame(0.0);
        assert!(rt.find("viewer-copy-progress").is_some(), "copy progress is visible");

        assert!(rt.state.apply(state::Update::ClipCopyProgress(0.5)));
        assert_eq!(rt.state.viewer_copy_progress, Some(0.5));
        let mut copied = rt.state.clips[0].clone();
        copied.clip_id = "sample-copy".into();
        copied.path = sample_home()
            .join("A Short Hike")
            .join("Laqtah 2026-11-11 21-14 (trimmed).mp4")
            .to_string_lossy()
            .into_owned();
        assert!(rt.state.apply(state::Update::ClipCopyFinished {
            result: Ok(copied.clone()),
            toast_until: Some(10.0),
        }));
        assert!(rt.state.viewer_copy_progress.is_none());
        assert_eq!(rt.state.selected_clip.as_deref(), Some("sample-copy"));
        assert_eq!(rt.state.view, state::View::Viewer);
        assert!(rt.state.clips.iter().any(|clip| clip.clip_id == "sample-copy"));
        assert!(
            rt.state
                .toast
                .as_ref()
                .is_some_and(|toast| toast.message == "New clip created" && !toast.error)
        );
        rt.invalidate();
        rt.frame(0.0);
        assert!(rt.find("viewer-copy-progress").is_none());
        assert!(rt.find("viewer-save-dialog").is_none());
        assert_eq!(actions.try_recv(), Ok(Action::LoadClipEdits("sample-copy".into())));
    }

    #[test]
    fn editor_edit_undo_and_export_uses_the_options_dialog() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Editor;
        state.clips = sample_clips();
        let prepared = sample_prepared(&state.clips[0]);
        state.selected_clip = Some(prepared.clip_id.clone());
        let mut edits = laqtah_media::edits::initial(&prepared);
        crate::editor::prepare_loaded_edits(&mut edits, prepared.duration_seconds);
        state.edits = Some(edits);
        state.prepared = Some(prepared);
        state.editor_seek(20.0);

        let mut rt = Runtime::new(state, view::view, (1180.0, 900.0), Env::new(true, 2.0));
        rt.frame(0.0);
        assert!(rt.find("editor-timeline-panel").is_some());
        click(&mut rt, "editor-tab-captions");
        assert!(rt.find("editor-captions-tab").is_some());
        assert!(rt.find("editor-audio-tab").is_none());
        assert!(rt.find("editor-audio-lane-1").is_none());
        assert!(rt.find("editor-audio-lane-2").is_none());
        rt.invalidate();
        rt.frame(0.0);
        click(&mut rt, "editor-split");
        assert_eq!(rt.state.edits.as_ref().unwrap().spans().len(), 2);
        click(&mut rt, "editor-undo");
        assert_eq!(rt.state.edits.as_ref().unwrap().spans().len(), 1);
        click(&mut rt, "editor-redo");
        assert_eq!(rt.state.edits.as_ref().unwrap().spans().len(), 2);

        click(&mut rt, "editor-export");
        assert!(rt.state.editor.export_open);
        assert!(rt.find("editor-export-preset").is_some());
        // Keep the dialog form deterministic while the header button sits behind the modal.
        rt.state.editor.export_preset = laqtah_contract::ExportPreset::Discord;
        rt.state.editor.export_resolution = laqtah_contract::ExportResolution::P1080;
        rt.state.editor.export_max_mb = 50;
        rt.invalidate();
        rt.frame(0.0);
        click(&mut rt, "editor-export-confirm");
        assert!(rt.state.exporting);
        let (edits, options) = actions
            .try_iter()
            .find_map(|action| match action {
                Action::ExportProject { edits, options } => Some((edits, options)),
                _ => None,
            })
            .expect("export project request");
        assert_eq!(edits.spans().len(), 2);
        assert_eq!(options.preset, laqtah_contract::ExportPreset::Discord);
        assert_eq!(options.resolution, laqtah_contract::ExportResolution::P1080);
        assert_eq!(options.destination, laqtah_contract::ExportDestination::Library);
        assert_eq!(options.max_size_mb, 50);
        assert!(rt.state.apply(state::Update::ExportProgress(0.4)));
        assert_eq!(rt.state.export_progress, Some(0.4));
        assert!(rt.state.apply(state::Update::ExportProjectFinished(Err("Encoder failed".into()))));
        assert!(!rt.state.exporting);
        assert!(rt.state.notice.as_ref().unwrap().error);
        assert!(rt.state.editor.export_open);
    }

    #[test]
    fn editor_timeline_split_duplicate_delete_text_and_undo_work_through_the_view() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Editor;
        state.clips = sample_clips();
        let prepared = sample_prepared(&state.clips[0]);
        state.selected_clip = Some(prepared.clip_id.clone());
        let mut edits = laqtah_media::edits::initial(&prepared);
        crate::editor::prepare_loaded_edits(&mut edits, prepared.duration_seconds);
        state.edits = Some(edits);
        state.prepared = Some(prepared);
        state.editor_seek(5.0);
        let mut rt = Runtime::new(state, view::view, (1280.0, 900.0), Env::new(true, 2.0));
        rt.frame(0.0);
        assert_eq!(rt.state.playhead(), 5.0);
        click(&mut rt, "editor-split");
        let spans = rt.state.edits.as_ref().unwrap().spans();
        assert_eq!(spans.len(), 2, "split at the playhead makes two kept spans");
        assert_eq!((spans[0].start, spans[0].end), (0.0, 5.0));
        assert_eq!((spans[1].start, spans[1].end), (5.0, 48.0));
        assert_eq!(rt.state.editor.selection, editor::EditorSelection::Segment(1));

        click(&mut rt, "editor-duplicate");
        assert_eq!(rt.state.edits.as_ref().unwrap().spans().len(), 3);
        assert_eq!(rt.state.editor.selection, editor::EditorSelection::Segment(2));
        click(&mut rt, "editor-undo");
        assert_eq!(rt.state.edits.as_ref().unwrap().spans().len(), 2);
        assert_eq!(rt.state.editor.selection, editor::EditorSelection::None);
        click(&mut rt, "editor-redo");
        assert_eq!(rt.state.edits.as_ref().unwrap().spans().len(), 3);

        click(&mut rt, "editor-segment-0-block");
        assert_eq!(rt.state.editor.selection, editor::EditorSelection::Segment(0));
        assert!(rt.find("editor-inspector").is_some());
        click(&mut rt, "editor-delete");
        let spans = rt.state.edits.as_ref().unwrap().spans();
        assert_eq!(spans.len(), 2);
        assert_eq!((spans[0].start, spans[0].end), (5.0, 48.0));
        assert!((spans[0].gap_before - 5.0).abs() < 1e-6, "deleting leaves empty space");
        // Deleting the empty space closes it and pulls the remaining clip back to 0:00.
        click(&mut rt, "editor-segment-0-block");
        let gap_id = rt.state.editor.selection.clone();
        assert!(matches!(gap_id, editor::EditorSelection::Segment(0)));
        rt.state.editor_select(editor::EditorSelection::Gap(0));
        rt.invalidate();
        rt.frame(1.0 / 60.0);
        click(&mut rt, "editor-delete");
        assert!(rt.state.edits.as_ref().unwrap().spans()[0].gap_before.abs() < 1e-6);

        click(&mut rt, "editor-toolbar-add-text");
        assert_eq!(rt.state.edits.as_ref().unwrap().texts.len(), 1);
        let id = rt.state.edits.as_ref().unwrap().texts[0].id.clone();
        assert_eq!(rt.state.editor.selection, editor::EditorSelection::Text(id.clone()));
        assert!(rt.find("editor-inspector-tabs").is_some());
        click(&mut rt, "editor-inspector-tab-content");
        assert!(rt.find("editor-text-content").is_some());
        click(&mut rt, "editor-inspector-tab-general");
        assert!(rt.find("editor-text-delete").is_some());
        click(&mut rt, "editor-text-delete");
        assert!(rt.state.edits.as_ref().unwrap().texts.is_empty());
        click(&mut rt, "editor-undo");
        assert_eq!(rt.state.edits.as_ref().unwrap().texts.len(), 1);
        click(&mut rt, &format!("editor-text-clip-{id}"));
        assert_eq!(rt.state.editor.selection, editor::EditorSelection::Text(id));
    }

    #[test]
    fn editor_adds_a_library_clip_sets_frame_and_transition() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Editor;
        state.clips = sample_clips();
        let prepared = sample_prepared(&state.clips[0]);
        state.selected_clip = Some(prepared.clip_id.clone());
        let mut edits = laqtah_media::edits::initial(&prepared);
        crate::editor::prepare_loaded_edits(&mut edits, prepared.duration_seconds);
        state.edits = Some(edits);
        state.prepared = Some(prepared);
        let mut rt = Runtime::new(state, view::view, (1280.0, 900.0), Env::new(true, 2.0));
        rt.frame(0.0);
        // Appending another library clip creates a second source span and asks for its media.
        click(&mut rt, "editor-add-clip-sample-1");
        let edits = rt.state.edits.as_ref().unwrap();
        assert_eq!(edits.sources, vec!["sample-1".to_string()]);
        assert_eq!(edits.spans().len(), 2);
        assert_eq!(edits.spans()[1].source, 1);
        assert!(edits.spans()[1].end > 90.0, "the full clip duration is appended");
        let actions: Vec<Action> = actions.try_iter().collect();
        assert!(
            actions.iter().any(
                |action| matches!(action, Action::PrepareEditorSource(id) if id == "sample-1")
            ),
            "the new source is prepared for preview: {actions:?}"
        );
        let extra = sample_prepared(&rt.state.clips[1]);
        assert!(rt.state.apply(state::Update::EditorSourcePrepared(extra)));
        assert!(rt.state.editor.extra_sources.contains_key("sample-1"));

        // Frame shape and blurred background live in the editor header.
        assert!(rt.find("editor-tab-clip").is_none());
        assert!(rt.find("editor-aspect").is_some());
        pick_segment(&mut rt, "editor-aspect", 2, 4);
        assert_eq!(
            rt.state.edits.as_ref().unwrap().settings.aspect,
            laqtah_contract::FrameAspect::Portrait
        );
        assert!(rt.find("editor-aspect-blur").is_some());
        click(&mut rt, "editor-aspect-blur");
        assert!(rt.state.edits.as_ref().unwrap().settings.background_blur);

        // Selecting the first span exposes a transition into the appended clip.
        rt.invalidate();
        rt.frame(0.0);
        click(&mut rt, "editor-segment-0-block");
        assert_eq!(rt.state.editor.selection, editor::EditorSelection::Segment(0));
        click(&mut rt, "editor-inspector-tab-playback");
        assert!(rt.find("editor-segment-transition").is_some());
        pick_segment(&mut rt, "editor-segment-transition", 1, 3);
        assert_eq!(
            rt.state.edits.as_ref().unwrap().spans()[0].transition,
            laqtah_contract::TransitionKind::Fade
        );
        click(&mut rt, "editor-inspector-tab-general");
        click(&mut rt, "editor-inspector-delete");
        assert_eq!(rt.state.edits.as_ref().unwrap().spans().len(), 1);
    }

    #[test]
    fn editor_text_keyframes_interpolate_and_undo() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Editor;
        state.clips = sample_clips();
        let prepared = sample_prepared(&state.clips[0]);
        state.selected_clip = Some(prepared.clip_id.clone());
        let mut edits = laqtah_media::edits::initial(&prepared);
        crate::editor::prepare_loaded_edits(&mut edits, prepared.duration_seconds);
        state.edits = Some(edits);
        state.prepared = Some(prepared);
        state.editor_seek(4.0);
        state.editor_add_text(crate::editor::TextPreset::Title);
        let id = state.edits.as_ref().unwrap().texts[0].id.clone();
        state.editor_seek(4.0);
        state.editor_add_text_keyframe(&id);
        assert_eq!(state.edits.as_ref().unwrap().texts[0].keyframes.len(), 1);
        state.editor_seek(6.0);
        state.editor_begin_text_preview_drag(&id);
        state.editor_drag_text_position(&id, 0.2, -0.1);
        state.editor_commit_drag();
        let text = &state.edits.as_ref().unwrap().texts[0];
        assert_eq!(text.keyframes.len(), 2, "dragging with keys adds a key at the playhead");
        assert!((text.keyframes[0].x - 0.5).abs() < 1e-4);
        assert!((text.keyframes[1].x - 0.7).abs() < 1e-4);
        assert!((text.keyframes[1].y - 0.62).abs() < 1e-3);
        let middle = text.pose_at(text.start + 1.0);
        assert!((middle.x - 0.6).abs() < 1e-3, "keys interpolate: {middle:?}");
        state.undo();
        assert_eq!(state.edits.as_ref().unwrap().texts[0].keyframes.len(), 1);
        state.redo();
        assert_eq!(state.edits.as_ref().unwrap().texts[0].keyframes.len(), 2);
        state.editor_clear_text_keyframes(&id);
        assert!(state.edits.as_ref().unwrap().texts[0].keyframes.is_empty());
    }

    #[test]
    fn slider_and_typing_gestures_coalesce_into_one_undo_step() {
        let mut state = sample_editor();
        state.editor_select_text("sample-text");
        state.editor_edit_text_live("sample-text", |text| text.size = 0.12, false);
        state.editor_edit_text_live("sample-text", |text| text.size = 0.15, false);
        assert!(!state.history.can_undo(), "an active gesture stays out of undo history");
        assert_eq!(state.edits.as_ref().unwrap().texts[0].size, 0.15);
        state.commit_live_edit();
        assert!(state.history.can_undo());
        state.undo();
        assert_eq!(state.edits.as_ref().unwrap().texts[0].size, 0.09);
        assert!(!state.history.can_undo(), "one gesture is one undo entry");

        state.editor_select_text("sample-text");
        state.editor.text_edit = rune::TextEdit::new("Hello");
        state.editor_type_text_buffer();
        state.editor.text_edit = rune::TextEdit::new("Hello world");
        state.editor_type_text_buffer();
        assert_eq!(state.edits.as_ref().unwrap().texts[0].text, "Hello world");
        assert!(!state.history.can_undo(), "typing stays live until the field commits");
        state.commit_live_edit();
        state.undo();
        assert_eq!(state.edits.as_ref().unwrap().texts[0].text, "GG WP");
        assert!(!state.history.can_undo());
    }

    #[test]
    fn editor_speed_reverse_and_freeze_change_timeline_length() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Editor;
        state.clips = sample_clips();
        let prepared = sample_prepared(&state.clips[0]);
        state.selected_clip = Some(prepared.clip_id.clone());
        let mut edits = laqtah_media::edits::initial(&prepared);
        crate::editor::prepare_loaded_edits(&mut edits, prepared.duration_seconds);
        state.edits = Some(edits);
        state.prepared = Some(prepared);
        let mut rt = Runtime::new(state, view::view, (1280.0, 900.0), Env::new(true, 2.0));
        rt.frame(0.0);
        click(&mut rt, "editor-segment-0-block");
        assert_eq!(rt.state.editor.selection, editor::EditorSelection::Segment(0));
        click(&mut rt, "editor-inspector-tab-playback");
        assert!(rt.find("editor-segment-speed").is_some());
        pick_segment(&mut rt, "editor-segment-speed", 2, 4);
        assert_eq!(rt.state.edits.as_ref().unwrap().spans()[0].speed, 2.0);
        assert!((rt.state.edits.as_ref().unwrap().duration() - 24.0).abs() < 1e-6);
        assert_eq!(rt.state.editor_duration(), 24.0);
        click(&mut rt, "editor-segment-reverse");
        assert!(rt.state.edits.as_ref().unwrap().spans()[0].reverse);
        click(&mut rt, "editor-segment-freeze");
        assert!(rt.state.edits.as_ref().unwrap().spans()[0].is_freeze());
        click(&mut rt, "editor-segment-freeze");
        assert_eq!(rt.state.edits.as_ref().unwrap().spans()[0].speed, 1.0);
        assert!(rt.state.edits.as_ref().unwrap().spans()[0].reverse);
        rt.state.editor_seek(10.0);
        rt.state.editor_split();
        let spans = rt.state.edits.as_ref().unwrap().spans();
        assert_eq!(spans.len(), 2);
        assert!(spans[0].reverse && spans[1].reverse);
        assert!((spans[0].start - 38.0).abs() < 1e-6 && (spans[0].end - 48.0).abs() < 1e-6);
        assert!(spans[1].start.abs() < 1e-6 && (spans[1].end - 38.0).abs() < 1e-6);
        rt.state.undo();
        assert_eq!(rt.state.edits.as_ref().unwrap().spans().len(), 1);
    }

    #[test]
    fn editor_trim_previews_the_edge_frame_and_freezes_scale_until_fit() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Editor;
        state.clips = sample_clips();
        let prepared = sample_prepared(&state.clips[0]);
        state.selected_clip = Some(prepared.clip_id.clone());
        let mut edits = laqtah_media::edits::initial(&prepared);
        crate::editor::prepare_loaded_edits(&mut edits, prepared.duration_seconds);
        state.edits = Some(edits);
        state.prepared = Some(prepared);
        state.editor_seek(10.0);
        let frozen = state.editor_view_duration();
        assert!((frozen - state.editor_workspace_duration()).abs() < 1e-6);
        state.editor_begin_segment_edge(0, false);
        state.editor_drag_segment_edge(0, false, -5.0);
        assert!((state.edits.as_ref().unwrap().duration() - 43.0).abs() < 1e-6);
        assert!(
            (state.editor_view_duration() - frozen).abs() < 1e-6,
            "the timeline scale stays frozen while trimming"
        );
        assert!((state.playhead() - 42.999).abs() < 1e-3, "trimming previews the kept edge frame");
        state.editor_drag_segment_edge(0, false, -8.0);
        assert!((state.edits.as_ref().unwrap().duration() - 40.0).abs() < 1e-6);
        assert!((state.editor_view_duration() - frozen).abs() < 1e-6);
        state.editor_commit_drag();
        assert!((state.playhead() - 10.0).abs() < 1e-6, "the playhead returns after trimming");
        assert!(
            (state.editor_view_duration() - state.editor_workspace_duration()).abs() < 1e-6,
            "the timeline fits the edited duration plus trailing workspace after the trim"
        );

        state.editor_begin_segment_edge(0, true);
        state.editor_drag_segment_edge(0, true, 3.0);
        {
            let edits = state.edits.as_ref().unwrap();
            let span = edits.spans()[0];
            assert!((span.start - 3.0).abs() < 1e-6);
            assert!((span.length() - 37.0).abs() < 1e-6);
            assert!((span.gap_before - 3.0).abs() < 1e-6, "start trim leaves plain empty space");
            assert!(
                (edits.duration() - 40.0).abs() < 1e-6,
                "the clip end stays anchored while the head is trimmed"
            );
        }
        assert!(
            (state.playhead() - 3.0).abs() < 1e-6,
            "start trimming previews the first kept frame at the moved edge"
        );
        state.editor_cancel_drag();
        assert!((state.edits.as_ref().unwrap().duration() - 40.0).abs() < 1e-6);
        assert!((state.playhead() - 10.0).abs() < 1e-6);
        assert!((state.editor_view_duration() - state.editor_workspace_duration()).abs() < 1e-6);
    }

    #[test]
    fn editor_trim_leaves_overlays_in_place_and_deleting_empty_space_ripples() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Editor;
        state.clips = sample_clips();
        let prepared = sample_prepared(&state.clips[0]);
        state.selected_clip = Some(prepared.clip_id.clone());
        let mut edits = laqtah_media::edits::initial(&prepared);
        crate::editor::prepare_loaded_edits(&mut edits, prepared.duration_seconds);
        edits.texts = vec![
            laqtah_contract::TextOverlay {
                id: "early".into(),
                text: "Early".into(),
                start: 0.5,
                end: 2.0,
                layer: 0,
                x: 0.5,
                y: 0.5,
                size: 0.08,
                color: "#ffffff".into(),
                font: laqtah_contract::TextFont::Sans,
                weight: 700,
                outline: true,
                opacity: 1.0,
                keyframes: Vec::new(),
            },
            laqtah_contract::TextOverlay {
                id: "late".into(),
                text: "Late".into(),
                start: 10.0,
                end: 13.0,
                layer: 0,
                x: 0.5,
                y: 0.5,
                size: 0.08,
                color: "#ffffff".into(),
                font: laqtah_contract::TextFont::Sans,
                weight: 700,
                outline: true,
                opacity: 1.0,
                keyframes: Vec::new(),
            },
        ];
        edits.captions = vec![laqtah_contract::CaptionCue {
            id: "cap".into(),
            start: 11.0,
            end: 12.0,
            text: "Cue".into(),
            layer: 0,
        }];
        edits.markers = vec![12.0];
        state.edits = Some(edits);
        state.prepared = Some(prepared);
        state.editor_seek(5.0);
        state.editor_begin_segment_edge(0, true);
        state.editor_drag_segment_edge(0, true, 3.0);
        {
            let edits = state.edits.as_ref().unwrap();
            assert_eq!(edits.texts.len(), 2, "trimming does not ripple overlays");
            assert!((edits.texts[1].start - 10.0).abs() < 1e-6);
            assert!((edits.captions[0].start - 11.0).abs() < 1e-6);
            assert!((edits.markers[0] - 12.0).abs() < 1e-6);
            assert!((edits.spans()[0].gap_before - 3.0).abs() < 1e-6);
            assert!((edits.duration() - 48.0).abs() < 1e-6);
        }
        state.editor_commit_drag();
        // Selecting the empty space and pressing Delete closes the hole and ripples overlays.
        state.editor_select(editor::EditorSelection::Gap(0));
        state.editor_delete_selection();
        {
            let edits = state.edits.as_ref().unwrap();
            assert_eq!(edits.texts.len(), 1, "the overlay inside the removed space is gone");
            assert_eq!(edits.texts[0].id, "late");
            assert!((edits.texts[0].start - 7.0).abs() < 1e-6);
            assert!((edits.texts[0].end - 10.0).abs() < 1e-6);
            assert!((edits.captions[0].start - 8.0).abs() < 1e-6);
            assert!((edits.markers[0] - 9.0).abs() < 1e-6);
            assert!(edits.spans()[0].gap_before.abs() < 1e-6);
            assert!((edits.duration() - 45.0).abs() < 1e-6);
        }
    }

    #[test]
    fn editor_non_ripple_trims_leave_consume_and_close_gaps() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Editor;
        state.clips = sample_clips();
        let prepared = sample_prepared(&state.clips[0]);
        state.selected_clip = Some(prepared.clip_id.clone());
        let mut edits = laqtah_media::edits::initial(&prepared);
        crate::editor::prepare_loaded_edits(&mut edits, prepared.duration_seconds);
        state.edits = Some(edits);
        state.prepared = Some(prepared);
        state.editor_seek(20.0);
        state.editor_split();
        assert_eq!(state.edits.as_ref().unwrap().spans().len(), 2);

        // Shortening the first clip's end leaves a gap before the second clip; the second
        // clip's source and timeline position stay put and total duration is unchanged.
        state.editor_begin_segment_edge(0, false);
        state.editor_drag_segment_edge(0, false, -5.0);
        {
            let edits = state.edits.as_ref().unwrap();
            assert!((edits.spans()[0].length() - 15.0).abs() < 1e-6);
            assert!((edits.spans()[1].gap_before - 5.0).abs() < 1e-6);
            assert!((edits.spans()[1].start - 20.0).abs() < 1e-6);
            assert!((edits.duration() - 48.0).abs() < 1e-6);
        }
        state.editor_commit_drag();

        // Extending the end back consumes the next clip's gap, then stops at that clip.
        state.editor_begin_segment_edge(0, false);
        state.editor_drag_segment_edge(0, false, 3.0);
        assert!((state.edits.as_ref().unwrap().spans()[1].gap_before - 2.0).abs() < 1e-6);
        state.editor_drag_segment_edge(0, false, 10.0);
        {
            let edits = state.edits.as_ref().unwrap();
            assert!((edits.spans()[0].length() - 20.0).abs() < 1e-6);
            assert!(edits.spans()[1].gap_before.abs() < 1e-6);
            assert!((edits.duration() - 48.0).abs() < 1e-6);
        }
        state.editor_commit_drag();
        state.editor_begin_segment_edge(0, false);
        state.editor_drag_segment_edge(0, false, -4.0);
        state.editor_commit_drag();
        assert!((state.edits.as_ref().unwrap().spans()[1].gap_before - 4.0).abs() < 1e-6);

        // Selecting empty space and pressing Delete closes the hole and pulls later clips left.
        state.editor_select(editor::EditorSelection::Gap(1));
        state.editor_delete_selection();
        {
            let edits = state.edits.as_ref().unwrap();
            assert!(edits.spans()[1].gap_before.abs() < 1e-6);
            assert!((edits.duration() - 44.0).abs() < 1e-6);
        }
        // Non-ripple end trim of the first clip leaves another hole before the second clip.
        state.editor_begin_segment_edge(0, false);
        state.editor_drag_segment_edge(0, false, -2.0);
        state.editor_commit_drag();
        {
            let edits = state.edits.as_ref().unwrap();
            assert!((edits.spans()[0].length() - 14.0).abs() < 1e-6);
            assert!((edits.spans()[1].gap_before - 2.0).abs() < 1e-6);
            assert!((edits.duration() - 44.0).abs() < 1e-6);
        }
        state.editor_close_gap(1);
        {
            let edits = state.edits.as_ref().unwrap();
            assert!(edits.spans()[1].gap_before.abs() < 1e-6);
            assert!((edits.duration() - 42.0).abs() < 1e-6);
        }
    }

    #[test]
    fn editor_timeline_trim_handle_tracks_the_pointer_and_shows_empty_space() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Editor;
        state.clips = sample_clips();
        let prepared = sample_prepared(&state.clips[0]);
        state.selected_clip = Some(prepared.clip_id.clone());
        let mut edits = laqtah_media::edits::initial(&prepared);
        crate::editor::prepare_loaded_edits(&mut edits, prepared.duration_seconds);
        state.edits = Some(edits);
        state.prepared = Some(prepared);
        let mut rt = Runtime::new(state, view::view, (1280.0, 900.0), Env::new(true, 2.0));
        rt.frame(0.0);
        let ([bx, _by, bw, _bh], _) = rt.presented("editor-segment-0-block").unwrap();
        let pps = bw / 48.0;
        assert!(
            rt.find("editor-inspector").is_none(),
            "the inspector is hidden while nothing is selected"
        );
        let ([hx, hy, hw, hh], _) = rt.presented("editor-segment-0-end").unwrap();
        let (sx, sy) = (hx + hw / 2.0, hy + hh / 2.0);
        rt.pointer_down(sx, sy);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(sx - 100.0, sy);
        rt.frame(1.0 / 60.0);
        assert!(rt.find("editor-inspector").is_some(), "selecting a segment opens the inspector");
        assert!(rt.find("editor-trim-tooltip").is_some());
        assert!(rt.find("editor-trim-guide").is_some());
        let trimmed = rt.state.edits.as_ref().unwrap().duration();
        assert!(
            (trimmed - (48.0 - 100.0 / f64::from(pps))).abs() < 0.2,
            "trim follows pointer: {trimmed}"
        );
        let (block_rect, _) = rt.presented("editor-segment-0-block").unwrap();
        assert!(
            (block_rect[2] - (bw - 100.0)).abs() < 2.0,
            "the block shrinks with the handle instead of the lane rescaling"
        );
        // Overshoot then come back: the edge is anchored to the press point, not accumulated.
        rt.pointer_move(sx - 160.0, sy);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(sx - 120.0, sy);
        rt.frame(1.0 / 60.0);
        let trimmed = rt.state.edits.as_ref().unwrap().duration();
        assert!(
            (trimmed - (48.0 - 120.0 / f64::from(pps))).abs() < 0.2,
            "trim edge tracks the pointer back: {trimmed}"
        );
        rt.pointer_up(sx - 120.0, sy);
        rt.frame(1.0 / 60.0);
        assert!(rt.find("editor-trim-tooltip").is_none());
        assert!(rt.find("editor-trim-guide").is_none());
        for step in 1..=30 {
            rt.invalidate();
            rt.frame(step as f64 / 60.0);
        }
        assert!(
            (rt.state.editor_view_duration() - rt.state.editor_workspace_duration()).abs() < 1e-6,
            "the timeline fits the edited duration plus trailing workspace after release"
        );
        assert!(
            rt.state.editor_workspace_tail() >= 3.0 - 1e-6,
            "trailing workspace stays visible even without dragging"
        );
        assert!(rt.find("editor-timeline-end").is_some());
        assert!(rt.find("editor-timeline-space").is_some());
        let (fitted, _) = rt.presented("editor-segment-0-block").unwrap();
        assert!(
            (fitted[2] - bw).abs() < 3.0,
            "the workspace tail keeps the content scale steady: {} vs {bw}",
            fitted[2]
        );
        assert!(bx >= 0.0);

        // Start trim leaves plain empty space (black in preview/export) and keeps the end fixed.
        let (after_fit, _) = rt.presented("editor-segment-0-block").unwrap();
        let ([lx, ly, lw, lh], _) = rt.presented("editor-segment-0-start").unwrap();
        let (lsx, lsy) = (lx + lw / 2.0, ly + lh / 2.0);
        let x_before = after_fit[0];
        let right_before = after_fit[0] + after_fit[2];
        rt.pointer_down(lsx, lsy);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(lsx + 80.0, lsy);
        rt.frame(1.0 / 60.0);
        let (during, _) = rt.presented("editor-segment-0-block").unwrap();
        assert!(
            (during[0] - (x_before + 80.0)).abs() < 2.5,
            "start trim edge follows the pointer: {} vs {}",
            during[0],
            x_before + 80.0
        );
        assert!((during[2] - (after_fit[2] - 80.0)).abs() < 2.5);
        assert!(
            (during[0] + during[2] - right_before).abs() < 2.5,
            "the kept side of the clip stays anchored during the trim preview"
        );
        assert!(rt.find("editor-trim-guide").is_some());
        rt.pointer_up(lsx + 80.0, lsy);
        rt.frame(1.0 / 60.0);
        for step in 1..=10 {
            rt.invalidate();
            rt.frame(2.0 + step as f64 / 60.0);
        }
        let (gapped, _) = rt.presented("editor-segment-0-block").unwrap();
        assert!(
            (gapped[0] - (x_before + 80.0)).abs() < 3.0,
            "start trim leaves the black space where the edge was dragged"
        );
        assert!(
            (gapped[2] - (after_fit[2] - 80.0)).abs() < 3.0,
            "the trimmed clip keeps its shorter length"
        );
        let duration_with_gap = rt.state.editor_duration();
        assert!(rt.find("editor-gap-0").is_some(), "empty space stays selectable");
        click(&mut rt, "editor-gap-0");
        assert_eq!(rt.state.editor.selection, editor::EditorSelection::Gap(0));
        rt.invalidate();
        rt.frame(4.0);
        assert!(rt.find("editor-gap-inspector-body").is_some());
        assert!(rt.find("editor-gap-delete").is_some());
        click(&mut rt, "editor-delete");
        for step in 1..=10 {
            rt.invalidate();
            rt.frame(4.0 + step as f64 / 60.0);
        }
        let (closed, _) = rt.presented("editor-segment-0-block").unwrap();
        assert!(
            (closed[0] - x_before).abs() < 3.0,
            "Delete on selected empty space pulls the clip back to the start"
        );
        assert!(rt.find("editor-gap-0").is_none());
        assert!(rt.state.editor_duration() < duration_with_gap);

        // Create empty space again, then grab the whole clip body and pull it to 0:00.
        let (before_move, _) = rt.presented("editor-segment-0-block").unwrap();
        let ([sx2, sy2, sw2, sh2], _) = rt.presented("editor-segment-0-start").unwrap();
        let (psx, psy) = (sx2 + sw2 / 2.0, sy2 + sh2 / 2.0);
        rt.pointer_down(psx, psy);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(psx + 60.0, psy);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(psx + 60.0, psy);
        rt.frame(1.0 / 60.0);
        for step in 1..=10 {
            rt.invalidate();
            rt.frame(5.0 + step as f64 / 60.0);
        }
        let (gapped2, _) = rt.presented("editor-segment-0-block").unwrap();
        let source_span = rt.state.edits.as_ref().unwrap().spans()[0];
        let source_start = source_span.start;
        let source_span_len = source_span.length();
        let cx = gapped2[0] + gapped2[2] / 2.0;
        let cy = gapped2[1] + gapped2[3] / 2.0;
        rt.pointer_down(cx, cy);
        rt.frame(1.0 / 60.0);
        rt.pointer_move(cx - 120.0, cy);
        rt.frame(1.0 / 60.0);
        assert!(rt.find("editor-move-tooltip").is_some());
        assert!(rt.find("editor-snap-line").is_some(), "dragging to 0:00 snaps");
        rt.pointer_up(cx - 120.0, cy);
        rt.frame(1.0 / 60.0);
        for step in 1..=10 {
            rt.invalidate();
            rt.frame(6.0 + step as f64 / 60.0);
        }
        let (moved, _) = rt.presented("editor-segment-0-block").unwrap();
        assert!(
            (moved[0] - before_move[0]).abs() < 3.0,
            "grab the whole clip body and pull it back to 0:00"
        );
        assert!(
            (rt.state.edits.as_ref().unwrap().spans()[0].length() - source_span_len).abs() < 1e-6,
            "moving the clip keeps its source length"
        );
        assert!(
            (moved[2] - bw).abs() < 3.0,
            "after the move the timeline auto-fits the clip to full width"
        );
        assert_eq!(
            rt.state.editor.selection,
            editor::EditorSelection::Segment(0),
            "moving the clip selects the clip, not empty space"
        );
        assert!(rt.state.edits.as_ref().unwrap().spans()[0].gap_before.abs() < 1e-6);
        assert!(
            (rt.state.edits.as_ref().unwrap().spans()[0].start - source_start).abs() < 1e-6,
            "moving the clip does not change its source trim"
        );
        assert!(rt.find("editor-gap-0").is_none());
    }

    #[test]
    fn editor_adds_graphics_and_edits_them_on_preview_and_timeline() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Editor;
        state.clips = sample_clips();
        let prepared = sample_prepared(&state.clips[0]);
        state.selected_clip = Some(prepared.clip_id.clone());
        let mut edits = laqtah_media::edits::initial(&prepared);
        crate::editor::prepare_loaded_edits(&mut edits, prepared.duration_seconds);
        state.edits = Some(edits);
        state.prepared = Some(prepared);
        let mut rt = Runtime::new(state, view::view, (1280.0, 900.0), Env::new(true, 2.0));
        rt.frame(0.0);
        click(&mut rt, "editor-tab-graphics");
        assert!(rt.find("editor-graphics-tab").is_some());
        click(&mut rt, "editor-add-shape-rect");
        let graphic = rt.state.edits.as_ref().unwrap().graphics[0].clone();
        assert_eq!(graphic.kind, laqtah_contract::GraphicKind::Shape);
        assert_eq!(graphic.shape, laqtah_contract::ShapeKind::Rectangle);
        let id = graphic.id.clone();
        assert_eq!(rt.state.editor.selection, editor::EditorSelection::Graphic(id.clone()));
        assert!(rt.find(&format!("editor-graphic-item-{id}")).is_some());
        rt.invalidate();
        rt.frame(0.0);
        assert!(rt.find(&format!("editor-graphic-clip-{id}")).is_some());
        assert!(rt.find(&format!("editor-preview-graphic-{id}-0")).is_some());
        click(&mut rt, "editor-inspector-tab-transform");
        assert!(rt.find("editor-graphic-width").is_some());
        click(&mut rt, "editor-inspector-tab-style");
        pick_segment(&mut rt, "editor-graphic-shape", 1, 2);
        assert_eq!(
            rt.state.edits.as_ref().unwrap().graphics[0].shape,
            laqtah_contract::ShapeKind::Ellipse
        );
        rt.state.editor_edit_graphic(&id, |item| {
            item.x = 0.4;
            item.y = 0.3;
            item.opacity = 0.5;
        });
        assert!((rt.state.edits.as_ref().unwrap().graphics[0].x - 0.4).abs() < 1e-6);
        let before = rt.state.edits.as_ref().unwrap().graphics[0].clone();
        rt.state.editor_begin_graphic_preview_drag(&id);
        rt.state.editor_drag_graphic_position(&id, 0.1, -0.05);
        rt.state.editor_commit_drag();
        let moved = rt.state.edits.as_ref().unwrap().graphics[0].clone();
        assert!((moved.x - (before.x + 0.1)).abs() < 1e-5);
        assert!((moved.y - (before.y - 0.05)).abs() < 1e-5);
        rt.state.undo();
        assert!((rt.state.edits.as_ref().unwrap().graphics[0].x - before.x).abs() < 1e-6);

        click(&mut rt, "editor-add-sticker-0");
        click(&mut rt, "editor-add-blur-box");
        rt.state.editor_add_image_overlay("/tmp/laqtah-missing-image.png".into());
        let graphics = &rt.state.edits.as_ref().unwrap().graphics;
        assert_eq!(graphics.len(), 4);
        assert_eq!(graphics[1].kind, laqtah_contract::GraphicKind::Sticker);
        assert_eq!(graphics[2].kind, laqtah_contract::GraphicKind::BlurBox);
        assert_eq!(graphics[3].kind, laqtah_contract::GraphicKind::Image);
        let image_id = graphics[3].id.clone();
        let blur_id = graphics[2].id.clone();
        rt.invalidate();
        rt.frame(0.0);
        assert!(rt.find("editor-overlay-lane").is_some());
        assert!(rt.find(&format!("editor-graphic-clip-{image_id}")).is_some());
        rt.state.editor_select(editor::EditorSelection::Graphic(image_id.clone()));
        rt.invalidate();
        rt.frame(0.0);
        assert!(rt.find(&format!("editor-preview-graphic-{image_id}-3")).is_some());
        rt.state.editor_select(editor::EditorSelection::Graphic(blur_id));
        rt.invalidate();
        rt.frame(0.0);
        assert!(rt.find("editor-inspector-tab-general").is_some());
        click(&mut rt, "editor-inspector-tab-style");
        assert!(rt.find("editor-graphic-blur").is_some());
        click(&mut rt, "editor-inspector-tab-general");
        click(&mut rt, "editor-graphic-delete");
        assert_eq!(rt.state.edits.as_ref().unwrap().graphics.len(), 3);
        rt.state.undo();
        assert_eq!(rt.state.edits.as_ref().unwrap().graphics.len(), 4);
    }

    #[test]
    fn editor_captions_add_edit_import_and_export_srt() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Editor;
        state.clips = sample_clips();
        let prepared = sample_prepared(&state.clips[0]);
        state.selected_clip = Some(prepared.clip_id.clone());
        let mut edits = laqtah_media::edits::initial(&prepared);
        crate::editor::prepare_loaded_edits(&mut edits, prepared.duration_seconds);
        state.edits = Some(edits);
        state.prepared = Some(prepared);
        state.editor_seek(1.0);
        let mut rt = Runtime::new(state, view::view, (1280.0, 900.0), Env::new(true, 2.0));
        rt.frame(0.0);
        click(&mut rt, "editor-tab-captions");
        assert!(rt.find("editor-captions-tab").is_some());
        assert!(rt.find("editor-import-srt").is_some());
        click(&mut rt, "editor-add-caption");
        let cue = rt.state.edits.as_ref().unwrap().captions[0].clone();
        assert_eq!(cue.text, "Caption");
        assert!((cue.start - 1.0).abs() < 1e-6);
        let id = cue.id.clone();
        assert_eq!(rt.state.editor.selection, editor::EditorSelection::Caption(id.clone()));
        rt.invalidate();
        rt.frame(0.0);
        assert!(rt.find(&format!("editor-caption-clip-{id}")).is_some());
        assert!(rt.find(&format!("editor-preview-caption-{id}-0")).is_some());
        click(&mut rt, "editor-inspector-tab-content");
        assert!(rt.find("editor-caption-content").is_some());
        rt.state.editor.caption_edit = rune::TextEdit::new("Hello world");
        rt.state.editor_apply_caption_buffer();
        assert_eq!(rt.state.edits.as_ref().unwrap().captions[0].text, "Hello world");
        rt.state.undo();
        assert_eq!(rt.state.edits.as_ref().unwrap().captions[0].text, "Caption");
        rt.state.redo();
        assert_eq!(rt.state.edits.as_ref().unwrap().captions[0].text, "Hello world");
        let before_start = rt.state.edits.as_ref().unwrap().captions[0].start;
        rt.state.editor_begin_caption_timeline(&id);
        rt.state.editor_drag_caption_timeline(&id, 0.5, 0.0);
        rt.state.editor_commit_drag();
        assert!(
            (rt.state.edits.as_ref().unwrap().captions[0].start - (before_start + 0.5)).abs()
                < 1e-6
        );
        rt.state.undo();
        assert!((rt.state.edits.as_ref().unwrap().captions[0].start - before_start).abs() < 1e-6);

        let root = std::env::temp_dir()
            .join(format!("laqtah-ui-captions-{}", laqtah_storage::storage::new_clip_id()));
        std::fs::create_dir_all(&root).unwrap();
        let import_path = root.join("in.srt");
        std::fs::write(
            &import_path,
            "1\n00:00:00,500 --> 00:00:02,000\nImported line\n\n2\n00:00:02,500 --> 00:00:04,000\nSecond line\n",
        )
        .unwrap();
        rt.state.editor_import_srt(&import_path);
        let captions = rt.state.edits.as_ref().unwrap().captions.clone();
        assert_eq!(captions.len(), 2);
        assert_eq!(captions[0].text, "Imported line");
        assert!((captions[0].start - 0.5).abs() < 1e-6);
        rt.invalidate();
        rt.frame(0.0);
        assert!(rt.find("editor-overlay-lane").is_some());
        assert!(rt.find(&format!("editor-caption-clip-{}", captions[0].id)).is_some());
        let export_path = root.join("out.srt");
        rt.state.editor_export_srt(&export_path);
        let exported = std::fs::read_to_string(&export_path).unwrap();
        assert!(
            exported.contains("Imported line")
                && exported.contains("00:00:00,500 --> 00:00:02,000"),
            "{exported}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn editor_export_format_options_are_video_only() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Editor;
        state.clips = sample_clips();
        let prepared = sample_prepared(&state.clips[0]);
        state.selected_clip = Some(prepared.clip_id.clone());
        let mut edits = laqtah_media::edits::initial(&prepared);
        crate::editor::prepare_loaded_edits(&mut edits, prepared.duration_seconds);
        state.edits = Some(edits);
        state.prepared = Some(prepared);
        let mut rt = Runtime::new(state, view::view, (1280.0, 900.0), Env::new(true, 2.0));
        rt.frame(0.0);
        assert!(rt.find("editor-audio-tab").is_none());
        assert!(rt.find("editor-audio-lane-1").is_none());
        assert!(rt.find("editor-audio-lane-2").is_none());
        assert!(rt.find("editor-voice-lane").is_none());
        click(&mut rt, "editor-tab-captions");
        assert!(rt.find("editor-captions-tab").is_some());
        rt.invalidate();
        rt.frame(0.0);

        click(&mut rt, "editor-export");
        assert!(rt.state.editor.export_open);
        pick_segment(&mut rt, "editor-export-format", 1, 2);
        assert_eq!(rt.state.editor.export_format, laqtah_contract::ExportFormat::Gif);
        assert_eq!(
            rt.state.editor.export_destination,
            laqtah_contract::ExportDestination::ExportsFolder
        );
        pick_segment(&mut rt, "editor-export-format", 0, 2);
        assert_eq!(rt.state.editor.export_format, laqtah_contract::ExportFormat::Mp4);
        click(&mut rt, "editor-export-cancel");
        assert!(!rt.state.editor.export_open);
    }

    #[test]
    fn editor_drags_library_clip_onto_timeline_at_pointer() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Editor;
        state.clips = sample_clips();
        let prepared = sample_prepared(&state.clips[0]);
        state.selected_clip = Some(prepared.clip_id.clone());
        let mut edits = laqtah_media::edits::initial(&prepared);
        crate::editor::prepare_loaded_edits(&mut edits, prepared.duration_seconds);
        state.edits = Some(edits);
        state.prepared = Some(prepared);
        let mut rt = Runtime::new(state, view::view, (1280.0, 900.0), Env::new(true, 2.0));
        rt.frame(0.0);
        assert!(rt.find("editor-clip-in-timeline-sample-0").is_some());
        assert!(rt.find("editor-clip-in-timeline-sample-1").is_none());

        let ([cx, cy, cw, ch], _) = rt.presented("editor-clip-sample-1").unwrap();
        let ([lx, ly, lw, lh], _) = rt.presented("editor-timeline-lanes").unwrap();
        let pps = (lw - 28.0) / rt.state.editor_view_duration() as f32;
        let drop_x = lx + 14.0 + 10.0 * pps;
        let drop_y = ly + 70.0_f32.min(lh * 0.5);
        rt.pointer_down(cx + cw / 2.0, cy + ch / 2.0);
        rt.pointer_move(cx + cw / 2.0 + 24.0, cy + ch / 2.0);
        rt.frame(1.0 / 60.0);
        assert!(rt.is_app_dragging(), "dragging a media card starts an in-app drag");
        rt.pointer_move(drop_x, drop_y);
        rt.frame(2.0 / 60.0);
        rt.frame(3.0 / 60.0);
        let drop_time = rt.state.editor.clip_drop_time.expect("timeline tracks the drop");
        assert!(
            (drop_time - 48.0).abs() < 0.05,
            "dropping over the occupied clip snaps to its free end instead of splitting it: {drop_time}"
        );
        assert!(rt.find("editor-clip-drop-line").is_some(), "timeline shows the drop guide");
        rt.pointer_up(drop_x, drop_y);
        rt.frame(4.0 / 60.0);
        assert!(!rt.is_app_dragging());
        assert!(rt.state.editor.clip_drop_time.is_none());
        let edits = rt.state.edits.as_ref().unwrap();
        assert_eq!(edits.segments.len(), 2, "dropping on a clip never splits the existing clip");
        assert_eq!(edits.segments[1].source, 1);
        assert_eq!(edits.segments[1].gap_before, 0.0);
        assert_eq!(edits.segments[0].end, 48.0);
        assert_eq!((edits.segments[1].start, edits.segments[1].end), (0.0, 96.0));
        assert_eq!(rt.state.editor.selection, editor::EditorSelection::Segment(1));
        assert!(rt.find("editor-clip-in-timeline-sample-1").is_some());
        let actions: Vec<Action> = actions.try_iter().collect();
        assert!(
            actions.iter().any(
                |action| matches!(action, Action::PrepareEditorSource(id) if id == "sample-1")
            ),
            "the dropped source is prepared for preview: {actions:?}"
        );
        rt.state.undo();
        assert_eq!(rt.state.edits.as_ref().unwrap().spans().len(), 1);

        // Dropping in trailing workspace places the clip at that time with a gap, keeping the
        // original clip untouched at 0..48.
        let clip = rt.state.clips[1].clone();
        rt.state.editor_add_library_clip_at(&clip, Some(52.0));
        let edits = rt.state.edits.as_ref().unwrap();
        assert_eq!(edits.segments.len(), 2);
        assert_eq!(edits.segments[0].end, 48.0);
        assert!((edits.segments[0].gap_before).abs() < 1e-6);
        assert!((edits.segments[1].gap_before - 4.0).abs() < 1e-6);
    }

    #[test]
    fn editor_libraries_external_source_and_export_controls() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Editor;
        state.clips = sample_clips();
        let prepared = sample_prepared(&state.clips[0]);
        state.selected_clip = Some(prepared.clip_id.clone());
        let mut edits = laqtah_media::edits::initial(&prepared);
        crate::editor::prepare_loaded_edits(&mut edits, prepared.duration_seconds);
        state.edits = Some(edits);
        state.prepared = Some(prepared);
        state.editor_seek(2.0);
        let mut rt = Runtime::new(state, view::view, (1280.0, 900.0), Env::new(true, 2.0));
        rt.frame(0.0);

        // Library search and outside-library clip import (no separate External tab).
        assert!(rt.find("editor-media-search").is_some());
        assert!(rt.find("editor-media-source").is_none());
        assert!(rt.find("editor-import-video").is_some());
        let external_path = "/tmp/laqtah-outside-clip.mp4".to_string();
        rt.state.editor_request_external_clip(external_path.clone());
        assert_eq!(rt.state.editor.pending_external.as_deref(), Some(external_path.as_str()));
        assert!(actions.try_iter().any(|action| {
            matches!(action, Action::PrepareEditorSource(path) if path == external_path)
        }));
        let external = laqtah_contract::PreparedClip {
            clip_id: external_path.clone(),
            path: external_path.clone(),
            duration_seconds: 5.0,
            width: 1280,
            height: 720,
            tracks: Vec::new(),
        };
        assert!(rt.state.apply(state::Update::EditorSourcePrepared(external)));
        assert!(rt.state.editor.pending_external.is_none());
        assert!(rt.state.edits.as_ref().unwrap().sources.contains(&external_path));
        assert_eq!(rt.state.edits.as_ref().unwrap().spans().len(), 2);
        rt.invalidate();
        rt.frame(0.0);
        assert!(rt.find("editor-segment-1-block").is_some());

        // Text presets, expanded sticker categories, caption styles and clip looks.
        click(&mut rt, "editor-tab-text");
        click(&mut rt, "editor-text-style-3");
        assert_eq!(rt.state.editor.last_text_style, 3);
        assert_eq!(rt.state.edits.as_ref().unwrap().texts.last().unwrap().color, "#f2f3f5");
        click(&mut rt, "editor-tab-graphics");
        pick_segment(&mut rt, "editor-sticker-categories", 1, 5);
        click(&mut rt, "editor-add-sticker-12");
        assert_eq!(rt.state.edits.as_ref().unwrap().graphics.last().unwrap().sticker, "→");
        click(&mut rt, "editor-tab-captions");
        click(&mut rt, "editor-caption-style-2");
        assert_eq!(
            rt.state.edits.as_ref().unwrap().settings.caption_style,
            laqtah_contract::CaptionStyle::Bold
        );
        assert!(rt.find("editor-tab-audio").is_none());
        rt.state.editor_select_segment(0);
        rt.invalidate();
        rt.frame(0.0);
        click(&mut rt, "editor-inspector-tab-audio");
        assert!(rt.find("editor-audio-toggle-1").is_some());
        assert!(rt.find("editor-audio-toggle-2").is_some());
        assert!(rt.find("editor-track-volume-1").is_some());
        assert!(rt.find("editor-track-mono-1").is_some());
        assert!(
            rt.find("editor-track-key-add-1").is_none(),
            "volume automation keys stay out of the simplified track rows"
        );
        assert!(rt.find("editor-segment-detach-audio").is_some());
        assert!(
            rt.find("editor-audio-lane-1").is_none(),
            "audio stays off the timeline until Detach audio is used"
        );
        assert!(rt.find("editor-audio-block-1-0").is_none());
        assert!(rt.find("editor-audio-lane-header-1").is_none());
        click(&mut rt, "editor-audio-toggle-1");
        assert!(rt.state.edits.as_ref().unwrap().tracks[0].muted);
        assert!(!rt.state.edits.as_ref().unwrap().tracks[1].muted);
        click(&mut rt, "editor-audio-toggle-1");
        assert!(!rt.state.edits.as_ref().unwrap().tracks[0].muted);
        assert!(rt.find("editor-tab-clip").is_none());
        assert!(rt.find("editor-aspect").is_some());

        // Export controls expose frame rate and quality.
        click(&mut rt, "editor-export");
        assert!(rt.find("editor-export-format").is_some());
        assert!(rt.find("editor-export-fps").is_some());
        assert!(rt.find("editor-export-quality").is_some());
        pick_segment(&mut rt, "editor-export-fps", 2, 3);
        assert_eq!(rt.state.editor.export_fps, laqtah_contract::ExportFps::Fps60);
        rt.state.editor.export_quality = 85;
        let options = rt.state.editor_export_options();
        assert_eq!(options.fps, laqtah_contract::ExportFps::Fps60);
        assert_eq!(options.quality, 85);
        click(&mut rt, "editor-export-cancel");
    }

    #[test]
    fn editor_stacks_overlapping_overlays_into_separate_layers() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Editor;
        state.clips = sample_clips();
        let prepared = sample_prepared(&state.clips[0]);
        state.selected_clip = Some(prepared.clip_id.clone());
        let mut edits = laqtah_media::edits::initial(&prepared);
        crate::editor::prepare_loaded_edits(&mut edits, prepared.duration_seconds);
        edits.texts = vec![
            laqtah_contract::TextOverlay {
                id: "first".into(),
                text: "Bold Impact".into(),
                start: 0.0,
                end: 12.0,
                layer: 0,
                x: 0.5,
                y: 0.3,
                size: 0.09,
                color: "#ffffff".into(),
                font: laqtah_contract::TextFont::Sans,
                weight: 700,
                outline: true,
                opacity: 1.0,
                keyframes: Vec::new(),
            },
            laqtah_contract::TextOverlay {
                id: "second".into(),
                text: "Player One".into(),
                start: 4.0,
                end: 10.0,
                layer: 1,
                x: 0.5,
                y: 0.65,
                size: 0.08,
                color: "#ffd166".into(),
                font: laqtah_contract::TextFont::Sans,
                weight: 600,
                outline: true,
                opacity: 1.0,
                keyframes: Vec::new(),
            },
            laqtah_contract::TextOverlay {
                id: "third".into(),
                text: "Later".into(),
                start: 13.0,
                end: 16.0,
                layer: 0,
                x: 0.5,
                y: 0.5,
                size: 0.08,
                color: "#ffffff".into(),
                font: laqtah_contract::TextFont::Sans,
                weight: 600,
                outline: true,
                opacity: 1.0,
                keyframes: Vec::new(),
            },
        ];
        state.edits = Some(edits);
        state.prepared = Some(prepared);
        let mut rt = Runtime::new(state, view::view, (1280.0, 900.0), Env::new(true, 2.0));
        rt.frame(0.0);
        assert!(rt.find("editor-text-clip-first").is_some());
        assert!(rt.find("editor-text-clip-second").is_some());
        assert!(rt.find("editor-text-clip-third").is_some());
        assert!(rt.find("editor-overlay-lane").is_some());
        assert!(
            rt.find("editor-overlay-lane-1").is_some(),
            "the overlapping second text gets its own row"
        );
        assert!(
            rt.find("editor-overlay-lane-2").is_none(),
            "the non-overlapping third text reuses an upper row"
        );

        // Horizontal moves keep the stored layer; vertical drag explicitly changes it.
        rt.state.editor_begin_text_timeline("first");
        rt.state.editor_drag_text_timeline("first", 0.5, 0.0);
        rt.state.editor_commit_drag();
        let edits = rt.state.edits.as_ref().unwrap();
        assert_eq!(edits.texts[0].layer, 0, "moving in time never changes layers");
        assert!((edits.texts[0].start - 0.5).abs() < 1e-6);

        rt.state.editor_begin_text_timeline("second");
        rt.state.editor_drag_text_timeline("second", 0.0, 42.0);
        rt.state.editor_commit_drag();
        let edits = rt.state.edits.as_ref().unwrap();
        assert_eq!(edits.texts[1].layer, 2, "vertical drag moves the clip one layer");
        assert!((edits.texts[1].start - 4.0).abs() < 1e-6);
    }

    #[test]
    fn deleting_a_middle_overlay_compacts_empty_lanes() {
        let mut state = sample_editor();
        state.editor_seek(6.0);
        for _ in 0..3 {
            state.editor_add_text_style(0);
        }
        let layers: Vec<u16> =
            state.edits.as_ref().unwrap().texts.iter().map(|text| text.layer).collect();
        assert_eq!(layers, vec![0, 1, 2, 3]);
        let removed = state.edits.as_ref().unwrap().texts[2].id.clone();
        state.editor_delete_text(&removed);
        let layers: Vec<u16> =
            state.edits.as_ref().unwrap().texts.iter().map(|text| text.layer).collect();
        assert_eq!(layers, vec![0, 1, 2], "remaining overlays close the empty middle lane");
    }

    #[test]
    fn editor_detaches_audio_and_edits_clips_independently_of_video() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        state.view = state::View::Editor;
        state.clips = sample_clips();
        let prepared = sample_prepared(&state.clips[0]);
        state.selected_clip = Some(prepared.clip_id.clone());
        let mut edits = laqtah_media::edits::initial(&prepared);
        crate::editor::prepare_loaded_edits(&mut edits, prepared.duration_seconds);
        state.edits = Some(edits);
        state.prepared = Some(prepared);
        let mut rt = Runtime::new(state, view::view, (1280.0, 900.0), Env::new(true, 2.0));
        rt.frame(0.0);
        assert!(
            rt.find("editor-audio-detach").is_none(),
            "detaching audio lives in the inspector, not the timeline toolbar"
        );

        rt.state.editor_select_segment(0);
        rt.invalidate();
        rt.frame(0.0);
        click(&mut rt, "editor-inspector-tab-audio");
        assert!(
            rt.find("editor-audio-lane-1").is_none(),
            "linked audio is hidden on the timeline before detaching"
        );
        click(&mut rt, "editor-segment-detach-audio");
        let edits = rt.state.edits.as_ref().unwrap();
        assert!(edits.audio_detached);
        assert_eq!(edits.audio_clips.len(), 2, "one clip per prepared track");
        let track1 = edits.audio_clips.iter().find(|clip| clip.stream_index == 1).unwrap().clone();
        assert!(rt.find("editor-audio-lane-1").is_some());
        assert!(rt.find(&format!("editor-audio-clip-{}", track1.id)).is_some());
        assert!(
            rt.find("editor-audio-lane-header-1").is_none(),
            "detached clips carry their own headers instead of a lane header"
        );

        rt.state.editor_select_audio_clip(track1.id.clone());
        rt.state.editor_seek(10.0);
        rt.state.editor_split();
        let edits = rt.state.edits.as_ref().unwrap();
        assert_eq!(edits.spans().len(), 1, "video stays one unbroken span");
        assert_eq!(edits.audio_clips.len(), 3, "only the selected audio clip splits");
        let left = edits.audio_clips.iter().find(|clip| clip.id == track1.id).unwrap().clone();
        assert!((left.end - 10.0).abs() < 1e-6);

        rt.state.editor_begin_audio_drag(&track1.id, crate::editor::AudioDragEdge::End);
        rt.state.editor_drag_audio(&track1.id, crate::editor::AudioDragEdge::End, -2.0);
        rt.state.editor_commit_drag();
        let edits = rt.state.edits.as_ref().unwrap();
        let left = edits.audio_clips.iter().find(|clip| clip.id == track1.id).unwrap();
        assert!((left.end - 8.0).abs() < 1e-6);
        assert!((left.source_end - 8.0).abs() < 1e-6);
        assert_eq!(edits.spans().len(), 1, "trimming audio does not cut video");
        assert!((edits.spans()[0].end - 48.0).abs() < 1e-6);

        let right_id = edits
            .audio_clips
            .iter()
            .find(|clip| clip.stream_index == 1 && clip.id != track1.id)
            .unwrap()
            .id
            .clone();
        rt.state.editor_ripple_delete_audio_clip(&track1.id);
        let edits = rt.state.edits.as_ref().unwrap();
        let right = edits.audio_clips.iter().find(|clip| clip.id == right_id).unwrap();
        assert!((right.start - 2.0).abs() < 1e-6, "later audio on the track closes the gap");
        assert_eq!(edits.spans().len(), 1);
        assert!((edits.spans()[0].end - 48.0).abs() < 1e-6);
        laqtah_media::edits::validate(edits, 48.0, &[1, 2]).unwrap();
    }

    fn library_clip(
        id: &str,
        title: &str,
        game: Option<&str>,
        created_at_unix: u64,
        size_bytes: Option<u64>,
        favorite: bool,
    ) -> ClipSummary {
        ClipSummary {
            clip_id: id.into(),
            path: sample_home().join(format!("{id}.mp4")).to_string_lossy().into_owned(),
            title: Some(title.into()),
            created_at_unix,
            size_bytes,
            duration_seconds: 30.0,
            width: 1920,
            height: 1080,
            fps: 60,
            audio_labels: Vec::new(),
            game: game.map(Into::into),
            favorite,
        }
    }

    /// A Unix timestamp for a local calendar time, used by the date-section tests.
    fn local_unix(year: i32, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> u64 {
        use chrono::TimeZone;
        chrono::Local
            .with_ymd_and_hms(year, month, day, hour, minute, second)
            .single()
            .expect("the test timestamp exists in the local calendar")
            .timestamp()
            .try_into()
            .expect("the test timestamp is after the Unix epoch")
    }

    /// A local calendar time some whole days before today, so bucket tests do not depend on the
    /// wall-clock hour.
    fn local_days_ago(days: u32, hour: u32) -> u64 {
        use chrono::Datelike;
        let date = chrono::Local::now().date_naive() - chrono::Duration::days(i64::from(days));
        local_unix(date.year(), date.month(), date.day(), hour, 0, 0)
    }

    fn visible_ids(state: &State) -> Vec<String> {
        state.visible_clips().map(|clip| clip.clip_id.clone()).collect()
    }

    fn visible_ids_at(state: &State, now: u64) -> Vec<String> {
        state.visible_clips_at(now).map(|clip| clip.clip_id.clone()).collect()
    }

    fn section_ids<'a>(sections: &'a [(String, Vec<&'a ClipSummary>)]) -> Vec<Vec<&'a str>> {
        sections
            .iter()
            .map(|(_, clips)| clips.iter().map(|clip| clip.clip_id.as_str()).collect())
            .collect()
    }

    #[test]
    fn library_sort_modes_order_clips_inside_one_date_section() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        // All three timestamps share one calendar month, so the selected sort decides the order.
        state.clips = vec![
            library_clip("zulu", "Zulu", Some("Beta"), 300, Some(50), true),
            library_clip("alpha", "alpha", Some("alpha"), 100, Some(300), false),
            library_clip("bravo", "Bravo", None, 200, None, true),
        ];
        state.clips_loaded = true;

        for (sort, expected) in [
            (state::LibrarySort::Newest, ["zulu", "bravo", "alpha"]),
            (state::LibrarySort::Oldest, ["alpha", "bravo", "zulu"]),
            (state::LibrarySort::Largest, ["alpha", "zulu", "bravo"]),
            (state::LibrarySort::Smallest, ["zulu", "alpha", "bravo"]),
            (state::LibrarySort::NameAsc, ["alpha", "bravo", "zulu"]),
            (state::LibrarySort::Game, ["alpha", "zulu", "bravo"]),
        ] {
            state.library_sort = sort;
            assert_eq!(visible_ids(&state), expected, "{sort:?}");
        }
    }

    #[test]
    fn library_search_game_and_favorites_filters_combine_before_sorting() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        state.clips = vec![
            library_clip("zulu", "Zulu", Some("Beta"), 300, Some(50), true),
            library_clip("alpha", "alpha", Some("alpha"), 100, Some(300), false),
            library_clip("bravo", "Bravo", None, 200, None, true),
        ];
        state.clips_loaded = true;
        assert_eq!(state.library_games(), ["alpha", "Beta"]);

        state.library_favorites = true;
        assert_eq!(visible_ids(&state), ["zulu", "bravo"]);

        state.library_game_filter = state::GameFilter::NoGame;
        assert_eq!(visible_ids(&state), ["bravo"]);

        state.library_game_filter = state::GameFilter::Game("beta".into());
        state.library_favorites = false;
        state.library_search = rune::TextEdit::new("bet");
        state.library_sort = state::LibrarySort::Oldest;
        assert_eq!(visible_ids(&state), ["zulu"], "search matches the game name too");

        state.library_search = rune::TextEdit::new("alpha");
        state.library_game_filter = state::GameFilter::All;
        state.library_sort = state::LibrarySort::Newest;
        assert_eq!(visible_ids(&state), ["alpha"]);
    }

    #[test]
    fn date_buckets_split_on_local_calendar_days_and_months() {
        let today = state::CivilDate::new(2026, 12, 10);
        for (date, expected) in [
            (state::CivilDate::new(2026, 12, 10), state::DateBucket::Today),
            (state::CivilDate::new(2026, 12, 9), state::DateBucket::LastWeek),
            (state::CivilDate::new(2026, 12, 3), state::DateBucket::LastWeek),
            (state::CivilDate::new(2026, 12, 2), state::DateBucket::LastMonth),
            (state::CivilDate::new(2026, 11, 10), state::DateBucket::LastMonth),
            (
                state::CivilDate::new(2026, 11, 9),
                state::DateBucket::Month { year: 2026, month: 11 },
            ),
            (
                state::CivilDate::new(2025, 12, 31),
                state::DateBucket::Month { year: 2025, month: 12 },
            ),
        ] {
            assert_eq!(state::date_bucket(date, today), expected, "{date:?}");
        }

        // The same day-based boundaries survive a month rollover.
        let january = state::CivilDate::new(2027, 1, 2);
        assert_eq!(
            state::date_bucket(state::CivilDate::new(2027, 1, 1), january),
            state::DateBucket::LastWeek
        );
        assert_eq!(
            state::date_bucket(state::CivilDate::new(2026, 12, 26), january),
            state::DateBucket::LastWeek
        );
        assert_eq!(
            state::date_bucket(state::CivilDate::new(2026, 12, 25), january),
            state::DateBucket::LastMonth
        );
        assert_eq!(
            state::date_bucket(state::CivilDate::new(2026, 12, 3), january),
            state::DateBucket::LastMonth
        );
        assert_eq!(
            state::date_bucket(state::CivilDate::new(2026, 12, 2), january),
            state::DateBucket::Month { year: 2026, month: 12 }
        );

        assert_eq!(state::DateBucket::Today.label(), "Today");
        assert_eq!(state::DateBucket::LastWeek.label(), "Last week");
        assert_eq!(state::DateBucket::LastMonth.label(), "Last month");
        assert_eq!(state::DateBucket::Month { year: 2026, month: 11 }.label(), "November 2026");
    }

    #[test]
    fn date_sections_split_at_local_midnight_and_order_months_newest_first() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        let now = local_unix(2026, 12, 10, 12, 0, 0);
        state.clips = vec![
            library_clip(
                "today-morning",
                "Today morning",
                Some("Beta"),
                local_unix(2026, 12, 10, 8, 0, 0),
                Some(10),
                false,
            ),
            library_clip(
                "today-late",
                "Today late",
                Some("Beta"),
                local_unix(2026, 12, 10, 9, 0, 0),
                Some(20),
                false,
            ),
            library_clip(
                "midnight-after",
                "After midnight",
                None,
                local_unix(2026, 12, 10, 0, 0, 1),
                Some(30),
                false,
            ),
            library_clip(
                "midnight-before",
                "Before midnight",
                None,
                local_unix(2026, 12, 9, 23, 59, 59),
                Some(40),
                false,
            ),
            library_clip(
                "week",
                "Week",
                Some("Alpha"),
                local_unix(2026, 12, 3, 12, 0, 0),
                Some(50),
                false,
            ),
            library_clip(
                "month",
                "Month",
                None,
                local_unix(2026, 12, 2, 12, 0, 0),
                Some(60),
                false,
            ),
            library_clip(
                "november",
                "November",
                Some("Alpha"),
                local_unix(2026, 11, 9, 12, 0, 0),
                Some(70),
                false,
            ),
            library_clip(
                "october",
                "October",
                None,
                local_unix(2026, 10, 20, 12, 0, 0),
                Some(80),
                false,
            ),
        ];
        state.clips_loaded = true;

        let sections = state.date_sections_at(now);
        let labels: Vec<&str> = sections.iter().map(|(label, _)| label.as_str()).collect();
        assert_eq!(labels, ["Today", "Last week", "Last month", "November 2026", "October 2026"]);
        assert_eq!(
            section_ids(&sections),
            [
                vec!["today-late", "today-morning", "midnight-after"],
                vec!["midnight-before", "week"],
                vec!["month"],
                vec!["november"],
                vec!["october"],
            ]
        );
        let flat: Vec<String> = sections
            .iter()
            .flat_map(|(_, clips)| clips.iter().map(|clip| clip.clip_id.clone()))
            .collect();
        assert_eq!(visible_ids_at(&state, now), flat, "the grid and viewer share one order");

        state.library_sort = state::LibrarySort::Oldest;
        let sections = state.date_sections_at(now);
        let labels: Vec<&str> = sections.iter().map(|(label, _)| label.as_str()).collect();
        assert_eq!(
            labels,
            ["Today", "Last week", "Last month", "November 2026", "October 2026"],
            "the chosen sort never reorders the sections"
        );
        assert_eq!(
            section_ids(&sections),
            [
                vec!["midnight-after", "today-morning", "today-late"],
                vec!["week", "midnight-before"],
                vec!["month"],
                vec!["november"],
                vec!["october"],
            ],
            "the chosen sort runs inside each section"
        );
    }

    #[test]
    fn date_sections_keep_search_game_and_favorites_filters() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        let now = local_unix(2026, 12, 10, 12, 0, 0);
        state.clips = vec![
            library_clip(
                "today-favorite",
                "Today favorite",
                Some("Alpha"),
                local_unix(2026, 12, 10, 9, 0, 0),
                Some(10),
                true,
            ),
            library_clip(
                "today-other",
                "Today other",
                Some("Beta"),
                local_unix(2026, 12, 10, 10, 0, 0),
                Some(20),
                false,
            ),
            library_clip(
                "week-favorite",
                "Week favorite",
                Some("Alpha"),
                local_unix(2026, 12, 3, 12, 0, 0),
                Some(30),
                true,
            ),
            library_clip(
                "november-favorite",
                "November favorite",
                Some("Alpha"),
                local_unix(2026, 11, 9, 12, 0, 0),
                Some(40),
                true,
            ),
        ];
        state.clips_loaded = true;

        state.library_favorites = true;
        let sections = state.date_sections_at(now);
        let labels: Vec<&str> = sections.iter().map(|(label, _)| label.as_str()).collect();
        assert_eq!(labels, ["Today", "Last week", "November 2026"]);
        assert_eq!(
            section_ids(&sections),
            [vec!["today-favorite"], vec!["week-favorite"], vec!["november-favorite"],]
        );

        state.library_favorites = false;
        state.library_game_filter = state::GameFilter::Game("Beta".into());
        let sections = state.date_sections_at(now);
        let labels: Vec<&str> = sections.iter().map(|(label, _)| label.as_str()).collect();
        assert_eq!(labels, ["Today"]);
        assert_eq!(section_ids(&sections), [vec!["today-other"]]);

        state.library_game_filter = state::GameFilter::All;
        state.library_search = rune::TextEdit::new("favorite");
        let sections = state.date_sections_at(now);
        let labels: Vec<&str> = sections.iter().map(|(label, _)| label.as_str()).collect();
        assert_eq!(labels, ["Today", "Last week", "November 2026"]);
        assert_eq!(
            section_ids(&sections),
            [vec!["today-favorite"], vec!["week-favorite"], vec!["november-favorite"],]
        );
    }

    #[test]
    fn viewer_neighbors_follow_date_sections_and_the_chosen_sort() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        let now = local_unix(2026, 12, 10, 12, 0, 0);
        state.clips = vec![
            library_clip(
                "today-old",
                "Today old",
                Some("Beta"),
                local_unix(2026, 12, 10, 8, 0, 0),
                Some(10),
                true,
            ),
            library_clip(
                "today-new",
                "Today new",
                Some("Beta"),
                local_unix(2026, 12, 10, 10, 0, 0),
                Some(20),
                true,
            ),
            library_clip(
                "week",
                "Week",
                Some("Alpha"),
                local_unix(2026, 12, 3, 12, 0, 0),
                Some(30),
                false,
            ),
            library_clip("month", "Month", None, local_unix(2026, 12, 2, 12, 0, 0), Some(40), true),
            library_clip(
                "older",
                "Older",
                Some("Alpha"),
                local_unix(2026, 11, 9, 12, 0, 0),
                Some(50),
                false,
            ),
        ];
        state.clips_loaded = true;
        state.selected_clip = Some("today-old".into());
        state.library_sort = state::LibrarySort::Newest;
        let (previous, next) = state.viewer_neighbors_at(now);
        assert_eq!(previous.map(|clip| clip.clip_id.as_str()), Some("today-new"));
        assert_eq!(
            next.map(|clip| clip.clip_id.as_str()),
            Some("week"),
            "Last week follows Today even though it sorts after Today's clips"
        );

        state.library_sort = state::LibrarySort::Oldest;
        state.selected_clip = Some("today-new".into());
        let (previous, next) = state.viewer_neighbors_at(now);
        assert_eq!(previous.map(|clip| clip.clip_id.as_str()), Some("today-old"));
        assert_eq!(
            next.map(|clip| clip.clip_id.as_str()),
            Some("week"),
            "the chosen sort reorders clips inside Today, not the sections"
        );

        state.library_game_filter = state::GameFilter::Game("Beta".into());
        state.library_favorites = false;
        let (previous, next) = state.viewer_neighbors_at(now);
        assert_eq!(previous.map(|clip| clip.clip_id.as_str()), Some("today-old"));
        assert!(next.is_none(), "the filtered list ends after the two Today clips");
    }

    #[test]
    fn hover_preview_requires_a_stopped_recorder_and_stops_when_capture_starts() {
        let (mut state, _actions) = connected(CaptureStatus::Stopped);
        state.clips = sample_clips();
        state.clips_loaded = true;

        state.hover_card(Some("sample-0".into()));
        assert_eq!(state.hover_clip.as_deref(), Some("sample-0"));
        // The sample paths do not exist, so the decoder has nothing to show. That is the same
        // quiet fallback the UI uses for a corrupt clip: the still stays, no error banner.
        assert!(state.hover_pixels("sample-0").is_none());
        assert!(state.notice.is_none());

        state.apply(state::Update::Capture(capture(CaptureStatus::Ready)));
        assert!(state.hover_clip.is_none(), "capture stops a visible preview");
        state.hover_card(Some("sample-0".into()));
        assert!(state.hover_clip.is_none(), "no preview starts while the buffer is running");

        state.apply(state::Update::Capture(session_capture(CaptureStatus::Recording)));
        state.hover_card(Some("sample-0".into()));
        assert!(state.hover_clip.is_none(), "no preview starts during a session recording");

        state.apply(state::Update::Capture(capture(CaptureStatus::Stopped)));
        state.hover_card(Some("sample-0".into()));
        assert_eq!(state.hover_clip.as_deref(), Some("sample-0"));

        state.library_scroll.set(24.0);
        assert!(state.tick(0.0));
        assert!(state.hover_clip.is_none(), "scrolling drops the preview");
    }

    #[test]
    fn library_controls_fit_the_minimum_window() {
        let mut rt =
            Runtime::new(sample_library(), view::view, view::MIN_WINDOW, Env::new(true, 1.0));
        rt.frame(0.0);
        let (controls, _) = rt.presented("library-controls").unwrap();
        let (count, _) = rt.presented("library-count").unwrap();
        for key in ["library-search", "library-sort", "library-game-filter", "library-favorites"] {
            assert!(rt.find(key).is_some(), "{key} is on screen at the minimum window");
        }
        assert!(rt.find("library-group").is_none(), "there is no group-by-game control");
        assert!(count[0] + count[2] <= view::MIN_WINDOW.0);
        assert!(controls[0] + controls[2] <= view::MIN_WINDOW.0);
    }

    #[test]
    fn library_header_controls_change_sort_game_and_favorites() {
        let mut rt =
            Runtime::new(sample_library(), view::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("library-count").is_some());

        click(&mut rt, "library-sort");
        click(&mut rt, "option1");
        assert_eq!(rt.state.library_sort, state::LibrarySort::Oldest);

        click(&mut rt, "library-game-filter");
        click(&mut rt, "library-game-select-option-game-0");
        assert_eq!(rt.state.library_game_filter, state::GameFilter::Game("A Short Hike".into()));

        click(&mut rt, "library-favorites");
        assert!(rt.state.library_favorites);
        assert!(rt.find("clip-card-sample-0").is_some(), "the favorite stays");
        assert!(rt.find("clip-card-sample-1").is_none(), "the non-favorite is filtered");
        assert!(rt.find("clip-card-sample-2").is_none());

        click(&mut rt, "library-favorites");
        click(&mut rt, "library-game-filter");
        click(&mut rt, "library-game-select-option-all");
        assert_eq!(rt.state.library_game_filter, state::GameFilter::All);
        assert_eq!(rt.state.visible_clips().count(), 3);
    }

    #[test]
    fn clip_favorite_star_sends_set_favorite_without_opening_the_viewer() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.clips = sample_clips();
        state.clips_loaded = true;
        let mut rt = Runtime::new(state, view::view, (1180.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);

        click(&mut rt, "clip-favorite-sample-0");
        assert_eq!(
            actions.try_recv(),
            Ok(Action::SetFavorite { clip_id: "sample-0".into(), favorite: false })
        );
        assert!(actions.try_recv().is_err(), "one star press sends one favorite change");
        assert_eq!(rt.state.view, state::View::Library, "the star must not open the viewer");
        assert!(rt.state.selected_clip.is_none());

        click(&mut rt, "clip-favorite-sample-1");
        assert_eq!(
            actions.try_recv(),
            Ok(Action::SetFavorite { clip_id: "sample-1".into(), favorite: true })
        );
        assert_eq!(rt.state.view, state::View::Library);
    }

    #[test]
    fn clip_favorite_star_follows_the_controller_clip_update() {
        let mut rt =
            Runtime::new(sample_library(), view::view, (1180.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let star = |rt: &Runtime<State>| {
            rt.elements()
                .into_iter()
                .find(|element| element.key.as_deref() == Some("clip-favorite-sample-0"))
                .expect("the favorite star is on the first card")
        };
        let before = star(&rt);
        assert_eq!(before.role, "button");
        assert_eq!(before.label.as_deref(), Some("Remove from favorites"));
        assert_eq!(before.help.as_deref(), Some("Remove from favorites"));

        let mut clips = rt.state.clips.clone();
        clips[0].favorite = false;
        rt.state.apply(state::Update::Clips(clips));
        rt.invalidate();
        rt.frame(0.0);
        let after = star(&rt);
        assert_eq!(after.label.as_deref(), Some("Add to favorites"));
        assert_eq!(after.help.as_deref(), Some("Add to favorites"));
        assert_ne!(
            before.effective_fill, after.effective_fill,
            "a favorite clip's star keeps its active fill"
        );
    }

    #[test]
    fn clip_favorite_star_is_disabled_offline() {
        let (mut state, actions) = connected(CaptureStatus::Stopped);
        state.clips = sample_clips();
        state.clips_loaded = true;
        state.apply(state::Update::Offline("Recorder unavailable".into()));
        let mut rt = Runtime::new(state, view::view, (1180.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let star = rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some("clip-favorite-sample-0"))
            .expect("the favorite star is on the first card");
        assert!(star.disabled);
        click(&mut rt, "clip-favorite-sample-0");
        assert!(actions.try_recv().is_err(), "an offline star sends no action");
        assert_eq!(rt.state.view, state::View::Library);
    }

    #[test]
    fn draft_cards_have_no_favorite_star() {
        let mut state = sample_library();
        state.drafts = sample_drafts(&state.clips);
        let mut rt = Runtime::new(state, view::view, (1180.0, 1200.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let drafts: Vec<String> =
            rt.state.drafts.iter().map(|draft| draft.draft_id.clone()).collect();
        assert_eq!(drafts.len(), 2);
        for draft_id in &drafts {
            assert!(rt.find(&format!("draft-card-{draft_id}")).is_some());
            assert!(rt.find(&format!("clip-favorite-{draft_id}")).is_none());
        }
        let stars = rt
            .elements()
            .into_iter()
            .filter(|element| {
                element.key.as_deref().is_some_and(|key| key.starts_with("clip-favorite-"))
            })
            .count();
        assert_eq!(stars, rt.state.clips.len(), "only real clips get favorite stars");
    }

    #[test]
    fn library_renders_date_sections_and_has_no_group_by_game_control() {
        let mut state = sample_library();
        state.clips = vec![
            library_clip("today", "Today", Some("Beta"), local_days_ago(0, 12), Some(10), false),
            library_clip("week", "Week", Some("Beta"), local_days_ago(2, 12), Some(20), false),
            library_clip("month", "Month", Some("Beta"), local_days_ago(15, 12), Some(30), false),
            library_clip("older", "Older", Some("Beta"), local_days_ago(45, 12), Some(40), false),
        ];
        let mut rt = Runtime::new(state, view::view, (1180.0, 1600.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("library-group").is_none(), "the group-by-game toggle is gone");
        for index in 0..4 {
            assert!(
                rt.find(&format!("library-date-section-{index}")).is_some(),
                "section {index} renders"
            );
            assert!(rt.find(&format!("library-date-heading-{index}")).is_some());
        }
        assert!(rt.find("library-date-section-4").is_none());
        let heading_y: Vec<f32> = (0..4)
            .map(|index| rt.presented(&format!("library-date-heading-{index}")).unwrap().0[1])
            .collect();
        assert!(
            heading_y.windows(2).all(|pair| pair[0] < pair[1]),
            "sections run newest first: {heading_y:?}"
        );
        for id in ["today", "week", "month", "older"] {
            assert!(rt.find(&format!("clip-card-{id}")).is_some(), "{id} stays in the grid");
        }
        assert!(rt.find("clip-grid").is_some(), "the shared scroll key is kept");
    }

    #[test]
    fn library_distinguishes_no_clips_from_no_matching_clips() {
        let mut empty = sample_empty_library();
        empty.clips.clear();
        let mut rt = Runtime::new(empty, view::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("library-empty").is_some());
        assert!(rt.find("library-no-matches").is_none());

        let mut filtered = sample_library();
        filtered.library_search = rune::TextEdit::new("nothing matches this");
        let mut rt = Runtime::new(filtered, view::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert!(rt.find("library-no-matches").is_some());
        assert!(rt.find("library-empty").is_none());
        assert!(rt.find("clip-card-sample-0").is_none());
        click(&mut rt, "library-clear-filters");
        assert!(rt.state.library_search.text.is_empty());
        assert!(rt.find("clip-card-sample-0").is_some());
    }

    #[test]
    fn hover_preview_starts_after_the_delay_and_stops_on_leave_or_selection() {
        let mut rt =
            Runtime::new(sample_library(), view::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let (x, y) = rt.find("clip-card-sample-0").unwrap();
        rt.pointer_move(x, y);
        rt.frame(0.2);
        assert!(rt.state.hover_clip.is_none(), "the preview waits for the hover delay");
        rt.frame(0.25);
        assert_eq!(rt.state.hover_clip.as_deref(), Some("sample-0"));
        assert!(rt.state.hover_pixels("sample-0").is_none(), "a failed decode keeps the still");
        assert!(rt.find("clip-picture-sample-0").is_some());
        assert!(rt.state.notice.is_none(), "a decode failure is not a banner");

        rt.pointer_move(1.0, 1.0);
        rt.frame(0.0);
        assert!(rt.state.hover_clip.is_none(), "leaving the card stops the preview");

        rt.pointer_move(x, y);
        rt.frame(0.6);
        assert_eq!(rt.state.hover_clip.as_deref(), Some("sample-0"));
        click(&mut rt, "clip-card-sample-0");
        assert_eq!(rt.state.view, state::View::Viewer);
        assert!(rt.state.hover_clip.is_none(), "opening the viewer drops the preview");
    }

    #[test]
    fn hover_preview_never_starts_while_a_capture_is_running() {
        let mut state = sample_library();
        state.capture = Some(capture(CaptureStatus::Ready));
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let (x, y) = rt.find("clip-card-sample-0").unwrap();
        rt.pointer_move(x, y);
        rt.frame(0.6);
        assert!(rt.state.hover_clip.is_none());
        assert!(rt.find("clip-hover-preview-sample-0").is_none());
    }

    #[test]
    fn a_hovered_card_draws_decoded_preview_frames_without_audio() {
        const FRAME_TIME: f64 = 1.0 / 60.0;
        let path = std::env::temp_dir()
            .join(format!("laqtah-hover-ui-{}.mp4", laqtah_media::library::new_clip_id()));
        let generated = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=30"])
            .args(["-t", "2", "-c:v", "mpeg4", "-an"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(generated.status.success(), "{}", String::from_utf8_lossy(&generated.stderr));

        let mut state = sample_library();
        state.clips[0].path = path.to_string_lossy().into_owned();
        state.clips[0].duration_seconds = 2.0;
        let mut rt = Runtime::new(state, view::view, (1180.0, 760.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let (x, y) = rt.find("clip-card-sample-0").unwrap();
        rt.pointer_move(x, y);
        rt.frame(0.5);
        assert_eq!(rt.state.hover_clip.as_deref(), Some("sample-0"));

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut clock = 0.0;
        while std::time::Instant::now() < deadline {
            if rt.state.tick(clock) {
                rt.invalidate();
            }
            rt.frame(FRAME_TIME);
            if rt.find("clip-hover-preview-sample-0").is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            clock += FRAME_TIME;
        }
        assert!(
            rt.find("clip-hover-preview-sample-0").is_some(),
            "the sampled frames replace the still inside the card"
        );
        assert!(rt.state.notice.is_none(), "the preview never raises a banner");

        rt.pointer_move(1.0, 1.0);
        rt.frame(0.0);
        assert!(rt.find("clip-hover-preview-sample-0").is_none());
        drop(rt);
        std::fs::remove_file(path).unwrap();
    }
}
