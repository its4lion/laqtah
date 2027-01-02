//! The Rune view: a quiet desktop shell around one live recorder.
//!
//! Controls are ordinary Rune elements with stable keys, so the headless runtime can press the
//! same buttons a person does. Media surfaces (preview frames, filmstrip cells, waveform bars)
//! are the only places that draw custom content; the timeline editor lives in `editor_view`.

use crate::editor::{
    audio_waveform_envelope, waveform_display_level, waveform_envelope_points,
    waveform_ribbon_points,
};
use crate::filmstrip::VIEWER_FILMSTRIP_SAMPLES;
use crate::state::{
    Connection, GameFilter, HOVER_PREVIEW_DELAY, LibraryEntry, LibrarySort, NO_GAME_LABEL,
    OnboardingStep, Pending, SettingsSection, State, View, bytes_label, clip_game, clip_title,
    draft_title, duration_label, relative_time,
};
use crate::viewer_timeline::frames_to_seconds;
use laqtah_contract::{
    CaptureMode, CaptureStatus, ClipSummary, EditorDraft, MemoryInfo, PreparedTrack, Quality,
    RecordingChange, ReplayStorage, VideoCodec, VideoEncoder,
};
use laqtah_storage::appearance::{AppearanceMode, MotionChoice, PalettePreset, ThemeChoice};
use rune::tok::{self, type_};
use rune::{
    Anim, Color, Cursor, Curve, Cx, Easing, El, Icon, Phase, ScrollSpec, SurfaceFit, TextStyle,
    col, el, row, text,
};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, ControlSize, DescriptionList,
    DescriptionListLayout, Dialog, IconButton, IconButtonVariant, Keybind, Kit, Markdown, Progress,
    ProgressCircle, SegmentedControl, Select, SelectAppearance, SelectOption, Sidebar, SidebarRow,
    Skeleton, Slider, Switch, TextInput, Toast, ToastRegion, WindowTitlebar,
};

const DISPLAY: TextStyle = TextStyle::new(27.0, 700.0);
const HEADING: TextStyle = TextStyle::new(19.0, 650.0);
const SUBTITLE: TextStyle = TextStyle::new(13.5, 450.0);
const CAPTION: TextStyle = TextStyle::new(11.5, 500.0);
const SETTINGS_HINT: TextStyle = TextStyle::new(12.0, 450.0);
const SETTINGS_STAT: TextStyle = TextStyle::new(14.0, 550.0);
const SETTINGS_MEMORY: TextStyle = TextStyle::new(20.0, 650.0);
const NAV_WIDTH: f32 = 64.0;
const MONO: TextStyle = TextStyle::new(12.0, 550.0);
static ICON_PLAY: Icon = Icon {
    name: "media-play",
    view: 24.0,
    body: r#"<path d="M8 5v14l11-7z" fill="currentColor"/>"#,
};
static ICON_PAUSE: Icon = Icon {
    name: "media-pause",
    view: 24.0,
    body: r#"<path d="M6 19h4V5H6v14zm8-14v14h4V5h-4z" fill="currentColor"/>"#,
};
static ICON_VOLUME: Icon = Icon {
    name: "media-sound",
    view: 24.0,
    body: r#"<path d="M3 9v6h4l5 5V4L7 9H3zm13.5 3c0-1.77-1.02-3.29-2.5-4.03v8.05c1.48-.73 2.5-2.25 2.5-4.02zM14 3.23v2.06c2.89.86 5 3.54 5 6.71s-2.11 5.85-5 6.71v2.06c4.01-.91 7-4.49 7-8.77s-2.99-7.86-7-8.77z" fill="currentColor"/>"#,
};
static ICON_MUTED: Icon = Icon {
    name: "media-muted",
    view: 24.0,
    body: r#"<path d="M16.5 12c0-1.77-1.02-3.29-2.5-4.03v2.21l2.45 2.45c.03-.2.05-.41.05-.63zm2.5 0c0 .94-.2 1.82-.54 2.64l1.51 1.51C20.63 14.91 21 13.5 21 12c0-4.28-2.99-7.86-7-8.77v2.06c2.89.86 5 3.54 5 6.71s-2.11 5.85-5 6.71v2.06c1.38-.31 2.63-.95 3.69-1.81L19.73 21 21 19.73l-9-9L4.27 3 3 4.27 7.73 9H3v6h4l5 5v-6.73l4.25 4.25c-.67.52-1.42.93-2.25 1.18v2.06c1.38-.31 2.63-.95 3.69-1.81L19.73 21 21 19.73l-9-9L4.27 3zM12 4L9.91 6.09 12 8.18V4z" fill="currentColor"/>"#,
};
static ICON_STAR: Icon = Icon {
    name: "favorite-star",
    view: 24.0,
    body: r#"<path d="M12 17.27 18.18 21l-1.64-7.03L22 9.24l-7.19-.61L12 2 9.19 8.63 2 9.24l5.46 4.73L5.82 21z" fill="currentColor"/>"#,
};
const VIEWER_SCRIM: f32 = 112.0;
const VIEWER_TIMELINE_HEIGHT: f32 = 52.0;
/// Side breathing room for the ruler, filmstrip and its outside trim caps.
const VIEWER_TIMELINE_PADDING: f32 = 28.0;
const VIEWER_RULER_HEIGHT: f32 = 25.0;
const VIEWER_RULER_GAP: f32 = 4.0;
const VIEWER_PLAYHEAD_WIDTH: f32 = 4.0;
const VIEWER_TRIM_RAIL: f32 = 4.0;
const VIEWER_TRIM_CAP: f32 = 14.0;
const VIEWER_SCRIM_STOPS: [(f32, f32); 16] = [
    (0.0, 0.0),
    (0.081, 0.01),
    (0.155, 0.047),
    (0.225, 0.106),
    (0.29, 0.176),
    (0.353, 0.26),
    (0.412, 0.353),
    (0.471, 0.45),
    (0.529, 0.55),
    (0.588, 0.647),
    (0.647, 0.74),
    (0.71, 0.824),
    (0.775, 0.894),
    (0.845, 0.953),
    (0.919, 0.99),
    (1.0, 1.0),
];
const INSPECTOR_TITLE: TextStyle = TextStyle::new(16.0, 650.0);

/// The height of the app's own title bar, where the recording controls sit.
pub const TITLEBAR_HEIGHT: f32 = 46.0;

/// Horizontal padding on each side of the library content.
const LIBRARY_PADDING: f32 = 26.0;
/// Space between library card columns and rows.
const LIBRARY_CARD_GAP: f32 = 16.0;
/// Keeps library stills near 260 points wide instead of stretching four huge cards across a
/// wide window: about six columns at 1760 points, up to eight on an ultrawide display.
///
/// `width` is the usable content width inside the library padding, not the workspace width.
fn library_columns(width: f32) -> usize {
    let columns = ((width + LIBRARY_CARD_GAP) / (260.0 + LIBRARY_CARD_GAP)).floor() as usize;
    columns.clamp(2, 8)
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = s.effective_dark(cx.system_dark());
    // Apply the user's motion choice before any control or memo is built, so kit springs and
    // the app's own hover preview use it in this same frame.
    cx.reduced_motion(s.effective_reduced_motion(cx.system_reduced_motion()));
    let reduced_motion = cx.is_reduced_motion();
    let assets = crate::theme::assets(&s.appearance, dark);
    let t = *assets.page;
    let kit = assets.kit;
    cx.help_look(
        rune_kit::TooltipStyle::from_kit(kit, rune_kit::TooltipAppearance::Compact).help_look(),
    );
    let compact = cx.window_layout_with("workspace", |rect| rect[2] < 860.0).unwrap_or(false);
    let wide_settings =
        cx.window_layout_with("workspace", |rect| rect[2] >= 1020.0).unwrap_or(false);
    let columns = cx
        .window_layout_with("workspace", |rect| {
            library_columns((rect[2] - LIBRARY_PADDING * 2.0).max(0.0))
        })
        .unwrap_or(3);
    let mut overlays = Vec::new();
    let body = if let Some(step) = s.onboarding {
        onboarding(&t, kit, s, step, cx, &mut overlays)
    } else {
        match s.view {
            View::Library | View::Viewer => {
                library(&t, kit, s, columns, &mut overlays, reduced_motion)
            }
            View::Editor => crate::editor_view::view(&t, kit, s, cx, &mut overlays),
            View::Settings => settings(&t, kit, s, &mut overlays, wide_settings),
        }
    };
    let mut workspace = el().key("workspace").grow(1.0).min_w(0.0).h_full().child(body);
    if s.view == View::Viewer && !s.viewer_fullscreen && s.selected().is_some() {
        workspace = workspace.child(viewer_overlay(&t, kit, s, cx, compact));
    }
    if s.recording_menu_open {
        let panel = recording_menu(&t, kit, s, &mut overlays);
        overlays.insert(
            0,
            rune_kit::popover::anchored(
                kit,
                panel,
                "bar-recording-tab",
                rune_kit::Placement::BottomStart,
                0.0,
            ),
        );
    }
    let title = title_bar(&t, kit, s, cx, &mut overlays);
    let mut toasts = Vec::new();
    if s.settings_saved_until.is_some() {
        toasts.push(
            Toast::new("settings-saved-toast", "Settings saved")
                .icon(kit, &rune_theme_opencode::icons::CIRCLE_CHECK)
                .build(kit),
        );
    }
    if let Some(toast) = &s.toast {
        let icon = if toast.error {
            &rune_theme_opencode::icons::CIRCLE_X
        } else {
            &rune_theme_opencode::icons::CIRCLE_CHECK
        };
        toasts.push(
            Toast::new("app-toast", toast.message.as_str())
                .role(if toast.error { "alert" } else { "status" })
                .icon(kit, icon)
                .build(kit),
        );
    }
    if !toasts.is_empty() {
        let mut region = ToastRegion::new();
        for toast in toasts {
            region = region.toast(toast);
        }
        overlays.push(region.build(kit));
    }
    if s.view == View::Viewer {
        if !s.viewer_fullscreen
            && s.viewer_audio_menu
            && let Some(clip) = s.selected()
        {
            viewer_audio_dropdown(&t, kit, s, clip, &mut overlays);
        }
        if s.viewer_save_dialog {
            viewer_save_trim_dialog(kit, &mut overlays);
        }
        if let Some(progress) = s.viewer_update_progress {
            viewer_progress_dialog(
                kit,
                "viewer-update",
                "Updating clip",
                "Updating clip",
                progress,
                &mut overlays,
            );
        }
        if let Some(progress) = s.viewer_copy_progress {
            viewer_progress_dialog(
                kit,
                "viewer-copy",
                "Saving new clip",
                "Creating trimmed copy",
                progress,
                &mut overlays,
            );
        }
    }
    let main = row().grow(1.0).min_w(0.0).min_h(0.0);
    let main = if s.onboarding.is_some() || s.view == View::Editor {
        main.child(workspace)
    } else {
        main.child(sidebar(&t, kit, s)).child(workspace)
    };
    let mut root = col()
        .key("app-root")
        .w_full()
        .h_full()
        .fill(t.bg)
        .child(title)
        .child(main)
        .children(overlays);
    if cfg!(target_os = "linux") {
        for handle in resize_handles(s) {
            root = root.child(handle);
        }
    }
    if s.view == View::Viewer && s.viewer_fullscreen {
        root = root.child(fullscreen_player(&t, kit, s, cx));
    }
    root.on_layout(|s: &mut State, rect| s.window = (rect[2], rect[3]))
}

/// The window's own edges: a borderless window has no system resize grips. Edges are 6
/// points thick; corners are 12 point squares on top of them.
fn resize_handles(s: &State) -> Vec<El> {
    let (width, height) = s.window;
    if width <= 24.0 || height <= 24.0 {
        return Vec::new();
    }
    const EDGE: f32 = 6.0;
    const CORNER: f32 = 12.0;
    const RIGHT: u8 = 1;
    const LEFT: u8 = 2;
    const BOTTOM: u8 = 4;
    const TOP: u8 = 8;
    let grip =
        |key: &'static str, left: f32, top: f32, w: f32, h: f32, cursor: Cursor, sides: u8| {
            el().key(key).absolute(left, top).w(w).h(h).cursor(cursor).no_window_drag().on_drag(
                move |s: &mut State, drag: &mut rune::Drag, tx: &mut rune::Tx| {
                    let (width, height) = match drag.phase {
                        rune::Phase::Down => {
                            s.resize_base = Some(s.window);
                            s.window
                        }
                        _ => s.resize_base.unwrap_or(s.window),
                    };
                    let mut new_width = width;
                    let mut new_height = height;
                    if sides & RIGHT != 0 {
                        new_width = width + drag.dx;
                    }
                    if sides & LEFT != 0 {
                        new_width = width - drag.dx;
                    }
                    if sides & BOTTOM != 0 {
                        new_height = height + drag.dy;
                    }
                    if sides & TOP != 0 {
                        new_height = height - drag.dy;
                    }
                    tx.resize_window_instant((
                        new_width.max(MIN_WINDOW.0),
                        new_height.max(MIN_WINDOW.1),
                    ));
                },
            )
        };
    let column = Cursor::ResizeColumn;
    let row_cursor = Cursor::ResizeRow;
    vec![
        grip("resize-left", 0.0, 0.0, EDGE, height, column, LEFT),
        grip("resize-right", width - EDGE, 0.0, EDGE, height, column, RIGHT),
        grip("resize-top", 0.0, 0.0, width, EDGE, row_cursor, TOP),
        grip("resize-bottom", 0.0, height - EDGE, width, EDGE, row_cursor, BOTTOM),
        grip("resize-top-left", 0.0, 0.0, CORNER, CORNER, column, LEFT | TOP),
        grip("resize-top-right", width - CORNER, 0.0, CORNER, CORNER, column, RIGHT | TOP),
        grip("resize-bottom-left", 0.0, height - CORNER, CORNER, CORNER, column, LEFT | BOTTOM),
        grip(
            "resize-bottom-right",
            width - CORNER,
            height - CORNER,
            CORNER,
            CORNER,
            column,
            RIGHT | BOTTOM,
        ),
    ]
}

fn fullscreen_player(t: &tok::Theme, kit: &Kit, s: &State, cx: &Cx<State>) -> El {
    let player = col()
        .key("fullscreen-player")
        .modal_tx(true, State::back_to_library)
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(t.bg);
    if let Some(clip) = s.selected() {
        player.child(viewer_player(t, kit, s, cx, clip, true))
    } else {
        player.child(fullscreen_button(kit, s))
    }
}

fn fullscreen_button(kit: &Kit, s: &State) -> El {
    use rune_theme_opencode::icons;
    let (icon, label) = if s.viewer_fullscreen {
        (&icons::CLOSE, "Exit fullscreen (Esc)")
    } else {
        (&icons::OUTLINE_EXPAND, "Fullscreen")
    };
    IconButton::from_el_with(move |ink| rune::icon(icon, 20.0).color(ink).a11y_hidden())
        .variant(IconButtonVariant::Ghost)
        .control_size(ControlSize::Large)
        .help(label)
        .on_press(State::toggle_viewer_fullscreen)
        .build(kit)
        .key("viewer-fullscreen")
}

/// The viewer: a transparent stage on the left with the library still visible behind the
/// clip, and an always-on inspector on the right. Only the video and the data panel are solid;
/// the rest lets the library show through.
fn viewer_overlay(t: &tok::Theme, kit: &Kit, s: &State, cx: &Cx<State>, compact: bool) -> El {
    let Some(clip) = s.selected() else { return el() };
    // Clicking the empty stage outside the clip card closes the viewer. The card, arrows and
    // inspector absorb their own presses so only the surrounding empty space dismisses.
    let mut stage =
        col().key("viewer-stage").grow(1.0).min_w(0.0).min_h(0.0).on_press(State::back_to_library);
    if let Some(notice) = &s.notice {
        stage = stage.child(
            col()
                .key("viewer-notice")
                .w_full()
                .px(12.0)
                .pt(12.0)
                .on_press(|_: &mut State| {})
                .child(notice_bar(kit, notice)),
        );
    }
    stage = stage.child(viewer_player(t, kit, s, cx, clip, false));
    if compact && s.viewer_details {
        stage = stage.child(
            col()
                .key("viewer-compact-scroll")
                .h(170.0)
                .on_press(|_: &mut State| {})
                .scroll(ScrollSpec { stick_bottom: false })
                .child(clip_details(t, kit, clip)),
        );
    }
    if compact {
        let controls = row()
            .w_full()
            .gap(8.0)
            .center_y()
            .px(12.0)
            .pb(8.0)
            .on_press(|_: &mut State| {})
            .child(viewer_title_text(t, clip, SUBTITLE));
        stage = stage.child(
            controls
                .child(
                    Button::new(if s.viewer_details { "Hide details" } else { "Details" })
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| s.viewer_details = !s.viewer_details)
                        .build(kit)
                        .key("viewer-toggle-details"),
                )
                .child(viewer_close_icon(kit)),
        );
    }
    let mut body = row()
        .key("clip-viewer")
        .modal_tx(true, State::back_to_library)
        .modal_scope("workspace")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(stage);
    if !compact {
        body = body.child(
            col()
                .key("viewer-details-scroll")
                .w(272.0)
                .h_full()
                .min_h(0.0)
                .fill(t.card)
                .border_sides([0.0, 0.0, 0.0, 1.0], t.card_border)
                .on_press(|_: &mut State| {})
                .child(viewer_inspector(t, kit, s, clip)),
        );
    }
    el().key("viewer-overlay")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .fill(Color::BLACK.alpha(0.8))
        .child(row().key("viewer-panel").w_full().h_full().min_h(0.0).child(body))
}

fn viewer_close_icon(kit: &Kit) -> El {
    use rune_theme_opencode::icons;
    IconButton::new(&icons::CLOSE)
        .variant(IconButtonVariant::Danger)
        .control_size(ControlSize::Small)
        .help("Close viewer (Esc)")
        .on_press(State::back_to_library)
        .build(kit)
        .key("viewer-back")
}

fn viewer_inspector(t: &tok::Theme, kit: &Kit, s: &State, clip: &ClipSummary) -> El {
    let facts = clip_facts(clip);
    let name_value = el().key("inspector-name").w_full().min_w(0.0).child(viewer_title_text(
        t,
        clip,
        INSPECTOR_TITLE,
    ));
    let game = clip_game(clip).map(str::to_owned);
    let game_label = game.clone().unwrap_or_else(|| "Unknown game".into());
    let game_help = format!("Show clips from {game_label}");
    let game_value = el().key("inspector-game").w_full().min_w(0.0).child(inspector_link_button(
        kit,
        "viewer-filter-game",
        game_label,
        &rune_theme_opencode::icons::MONITOR,
        SUBTITLE,
        game_help,
        true,
        move |s: &mut State, tx: &mut rune::Tx| s.show_library_game(game.as_deref(), tx),
    ));
    let path = std::path::Path::new(&clip.path);
    let display = short_path(path);
    let folder = path.parent().unwrap_or(path).display().to_string();
    let location_value =
        el().key("inspector-location").w_full().min_w(0.0).child(inspector_link_button(
            kit,
            "viewer-open-folder",
            display,
            &rune_theme_opencode::icons::FOLDER,
            MONO,
            format!("Open folder: {folder}"),
            path.is_absolute(),
            move |s: &mut State, _tx: &mut rune::Tx| s.open_clip_folder(),
        ));
    let details = DescriptionList::new()
        .key("inspector-facts")
        .layout(DescriptionListLayout::Stacked)
        .control_size(ControlSize::Small)
        .label("Clip facts")
        .item_el("NAME", name_value)
        .item("RECORDED", facts.date)
        .item("DURATION", facts.duration)
        .item("FILE SIZE", facts.file_size)
        .item_el("GAME", game_value)
        .item_el("FILE LOCATION", location_value)
        .build(kit);
    col()
        .key("clip-details")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(inspector_header(kit))
        .child(
            col()
                .key("inspector-facts-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .child(col().w_full().px(14.0).pb(14.0).child(details)),
        )
        .child(inspector_delete_row(t, kit, s))
}

#[allow(clippy::too_many_arguments)]
fn inspector_link_button<F>(
    kit: &Kit,
    key: &'static str,
    label: String,
    leading: &'static Icon,
    style: TextStyle,
    help: String,
    enabled: bool,
    on_press: F,
) -> El
where
    F: Fn(&mut State, &mut rune::Tx) + 'static,
{
    let a11y = label.clone();
    Button::new(a11y)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .help(help)
        .leading_with(move |ink| rune::icon(leading, 16.0).color(ink).a11y_hidden())
        .label_with(move |_font, ink| {
            text(label).font(style).color(ink).grow(1.0).min_w(0.0).truncate()
        })
        .trailing_with(|ink| {
            rune::icon(&rune_theme_opencode::icons::CHEVRON_RIGHT, 14.0).color(ink).a11y_hidden()
        })
        .disabled(!enabled)
        .on_press(on_press)
        .build(kit)
        .key(key)
        .w_full()
        .min_w(0.0)
}

fn inspector_header(kit: &Kit) -> El {
    row().w_full().justify_end().px(14.0).pt(12.0).child(viewer_close_icon(kit))
}

fn viewer_title_text(t: &tok::Theme, clip: &ClipSummary, font: TextStyle) -> El {
    el().key("clip-title")
        .grow(1.0)
        .min_w(0.0)
        .child(text(clip_title(clip)).font(font).color(t.text).grow(1.0).min_w(0.0).truncate())
}

fn viewer_audio_tracks(s: &State, clip: &ClipSummary) -> Vec<(Option<u32>, String)> {
    let edits = s.edits.as_ref().filter(|edits| edits.clip_id == clip.clip_id);
    let prepared = s.viewer_prepared.as_ref().filter(|prepared| prepared.clip_id == clip.clip_id);
    if let Some(edits) = edits {
        return edits
            .tracks
            .iter()
            .enumerate()
            .map(|(position, track)| {
                let label = prepared
                    .and_then(|prepared| {
                        prepared.tracks.iter().find(|t| t.stream_index == track.stream_index)
                    })
                    .map(|track| track.label.clone())
                    .or_else(|| clip.audio_labels.get(position).cloned())
                    .unwrap_or_else(|| format!("Audio {}", track.stream_index));
                (Some(track.stream_index), label)
            })
            .collect();
    }
    if let Some(prepared) = prepared {
        return prepared.tracks.iter().map(|track| (None, track.label.clone())).collect();
    }
    clip.audio_labels.iter().map(|label| (None, label.clone())).collect()
}

fn viewer_audio_menu_panel(t: &tok::Theme, kit: &Kit, s: &State, clip: &ClipSummary) -> El {
    let tracks = viewer_audio_tracks(s, clip);
    let edits = s.edits.as_ref().filter(|edits| edits.clip_id == clip.clip_id);
    let mut panel = col()
        .key("viewer-audio-menu")
        .w(380.0)
        .padding(12.0)
        .gap(8.0)
        .fill(t.card)
        .radius(tok::radius::LG)
        .border(1.0, t.card_border)
        .child(row().w_full().px(6.0).child(text("Audio").font(type_::TITLE).color(t.text)));
    for (position, (stream_index, label)) in tracks.into_iter().enumerate() {
        let track_edit = stream_index.and_then(|index| {
            edits
                .and_then(|edits| edits.tracks.iter().find(|track| track.stream_index == index))
                .map(|track| (index, track))
        });
        let muted = track_edit.is_some_and(|(_, track)| track.muted);
        let mut top = row().w_full().gap(4.0).center_y().px(6.0).pt(5.0).pb(1.0);
        if let Some(index) = stream_index {
            let active = s.viewer_show_waveform && s.viewer_waveform_track == Some(index);
            let help = if active {
                format!("Hide waveform for {label}")
            } else {
                format!("Show waveform for {label}")
            };
            top = top.child(
                text(label.clone())
                    .font(type_::BODY)
                    .color(if muted { t.text_secondary } else { t.text })
                    .grow(1.0)
                    .min_w(0.0)
                    .wrap(),
            );
            top = top.child(
                IconButton::new(&rune_theme_opencode::icons::WAVEFORM)
                    .variant(if active {
                        IconButtonVariant::Contrast
                    } else {
                        IconButtonVariant::GhostMuted
                    })
                    .control_size(ControlSize::Small)
                    .help(help)
                    .on_press(move |s: &mut State| s.toggle_viewer_waveform_track(index))
                    .build(kit)
                    .key(format!("viewer-waveform-track-{index}")),
            );
        } else {
            let mut badge = el().size(26.0, 26.0).center().radius(tok::radius::SM).opacity(0.55);
            if muted {
                badge = badge
                    .child(rune::icon(&ICON_MUTED, 16.0).color(t.text_secondary).a11y_hidden());
            } else {
                badge = badge.child(rune::icon(&ICON_VOLUME, 16.0).color(t.text).a11y_hidden());
            }
            top = top
                .child(badge)
                .child(
                    text(label.clone())
                        .font(type_::BODY)
                        .color(t.text_secondary)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap(),
                )
                .key(format!("viewer-track-mute-label-{position}"));
        }
        let mut block = col().w_full().gap(1.0).radius(tok::radius::SM).hover(t.hover).child(top);
        if let Some((index, track)) = track_edit {
            let volume = if track.volume.is_finite() { track.volume.clamp(0.0, 2.0) } else { 1.0 };
            let mute_help = if muted { format!("Unmute {label}") } else { format!("Mute {label}") };
            block = block.child(
                row()
                    .w_full()
                    .gap(7.0)
                    .center_y()
                    .px(6.0)
                    .pb(5.0)
                    .child(
                        IconButton::new(if muted { &ICON_MUTED } else { &ICON_VOLUME })
                            .variant(if muted {
                                IconButtonVariant::Neutral
                            } else {
                                IconButtonVariant::GhostMuted
                            })
                            .control_size(ControlSize::Small)
                            .help(mute_help)
                            .on_press(move |s: &mut State| s.toggle_viewer_track_mute(index))
                            .build(kit)
                            .key(format!("viewer-track-mute-{index}")),
                    )
                    .child(
                        row()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(8.0)
                            .center_y()
                            .opacity(if muted { 0.55 } else { 1.0 })
                            .child(
                                Slider::new(format!("viewer-track-volume-{index}"), volume * 100.0)
                                    .range(0.0..=200.0)
                                    .step(1.0)
                                    .label(format!("{label} volume"))
                                    .hide_label()
                                    .fill()
                                    .on_change(move |s: &mut State, value, done| {
                                        s.viewer_set_track_volume_live(index, value / 100.0, done);
                                    })
                                    .build(kit),
                            )
                            .child(
                                text(format!("{:.0}%", volume * 100.0))
                                    .font(MONO)
                                    .color(t.text_secondary)
                                    .w(36.0)
                                    .justify_end(),
                            ),
                    ),
            );
        }
        panel = panel.child(block);
    }
    if s.viewer_audio_error.is_some() {
        panel = panel.child(
            text("Direct track playback is unavailable; using default audio.")
                .font(CAPTION)
                .color(t.text_secondary)
                .wrap()
                .key("viewer-audio-error")
                .px(6.0)
                .pt(4.0),
        );
    } else if edits.is_none() {
        let message = if s.connection == Connection::Ready {
            "Loading audio tracks…"
        } else {
            "Connect to the recorder to change audio tracks."
        };
        panel = panel.child(
            text(message)
                .font(CAPTION)
                .color(t.text_secondary)
                .wrap()
                .key("viewer-audio-hint")
                .px(6.0)
                .pt(4.0),
        );
    }
    panel
}

fn viewer_audio_trigger(kit: &Kit, s: &State, clip: &ClipSummary) -> El {
    if viewer_audio_tracks(s, clip).is_empty() {
        return el();
    }
    Button::new("Audio tracks")
        .help("Mute audio tracks")
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Regular)
        .leading_with(|ink| rune::icon(&ICON_VOLUME, 16.0).color(ink).a11y_hidden())
        .label_with(|font, ink| text("Audio").font(font).color(ink))
        .trailing_with(|ink| {
            rune::icon(&rune_kit::glyphs::CHEVRON_DOWN, 12.0).color(ink).a11y_hidden()
        })
        .expanded(s.viewer_audio_menu)
        .on_press(State::toggle_viewer_audio_menu)
        .build(kit)
        .key("viewer-audio-trigger")
}

fn viewer_audio_dropdown(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    clip: &ClipSummary,
    overlays: &mut Vec<El>,
) {
    let panel = viewer_audio_menu_panel(t, kit, s, clip)
        .role("dialog")
        .label("Audio tracks")
        .focus_return("viewer-audio-trigger")
        .modal(true, State::close_viewer_audio_menu);
    overlays.push(rune_kit::popover::anchored(
        kit,
        panel,
        "viewer-audio-trigger",
        rune_kit::Placement::TopStart,
        6.0,
    ));
}

fn inspector_delete_row(t: &tok::Theme, kit: &Kit, s: &State) -> El {
    let mut content = col().w_full().px(14.0).pt(10.0).pb(12.0).gap(8.0);
    if s.viewer_delete_confirm {
        content = content
            .child(
                text("Delete this clip and its edits? You can undo this.")
                    .font(CAPTION)
                    .color(t.text_secondary)
                    .wrap(),
            )
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        Button::new("Cancel")
                            .control_size(ControlSize::Small)
                            .on_press(State::cancel_delete_clip)
                            .build(kit)
                            .key("viewer-delete-cancel"),
                    )
                    .child(
                        Button::new("Delete")
                            .variant(ButtonVariant::Danger)
                            .control_size(ControlSize::Small)
                            .icon(&rune_theme_opencode::icons::TRASH)
                            .on_press(State::confirm_delete_clip)
                            .build(kit)
                            .key("viewer-delete-confirm"),
                    ),
            );
    } else {
        content = content.child(
            row().w_full().justify_start().child(
                Button::new("Delete")
                    .variant(ButtonVariant::Danger)
                    .control_size(ControlSize::Small)
                    .icon(&rune_theme_opencode::icons::TRASH)
                    .disabled(s.connection != Connection::Ready)
                    .on_press(State::ask_delete_clip)
                    .build(kit)
                    .key("viewer-delete"),
            ),
        );
    }
    col().w_full().child(el().h(1.0).w_full().fill(t.card_border)).child(content)
}

fn short_path(path: &std::path::Path) -> String {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    if let Some(home) = home
        && let Ok(rest) = path.strip_prefix(&home)
    {
        if rest.as_os_str().is_empty() {
            return "~".into();
        }
        return format!("~/{}", rest.display());
    }
    path.display().to_string()
}

fn viewer_player(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    cx: &Cx<State>,
    clip: &ClipSummary,
    fullscreen: bool,
) -> El {
    let ratio = if clip.width > 0 && clip.height > 0 {
        clip.width as f32 / clip.height as f32
    } else {
        16.0 / 9.0
    };
    let [available_width, available_height] = if fullscreen && s.window.0 > 0.0 && s.window.1 > 0.0
    {
        [s.window.0, s.window.1]
    } else if fullscreen {
        [560.0, 460.0]
    } else {
        cx.layout_size("viewer-player-row").unwrap_or([760.0, 520.0])
    };
    // The trim bar sits below the player at the bottom of the stage. The video itself takes
    // nearly all of the remaining height, the arrows overlay its sides and the transport is
    // drawn over a bottom scrim, so the picture stays as large as the window allows.
    let side_chrome = if fullscreen { 0.0 } else { 112.0 };
    let room = if fullscreen { available_height } else { (available_height - 16.0).max(0.0) };
    let width = (room * ratio).max(320.0).min((available_width - side_chrome).max(320.0));
    let height = width / ratio;
    let position = s.viewer_scrub.unwrap_or_else(|| s.playhead());
    let duration = clip.duration_seconds;
    let ready = preview_ready(s);
    let trimming = s.viewer_trim_edge.is_some();
    let controls = (!trimming).then(|| viewer_controls(kit, s, clip, position, ready));
    let picture = picture_area(t, kit, s, clip, None);
    let mut media = el()
        .w(width)
        .h(height)
        .cursor(Cursor::Pointer)
        .on_press(|s: &mut State, tx: &mut rune::Tx| {
            s.toggle_play();
            s.reveal_viewer_controls(tx);
        })
        .on_pointer_move_local(|s: &mut State, _p, tx| s.reveal_viewer_controls(tx))
        .child(picture);
    if let Some(mut overlay) = controls {
        let shown = s.viewer_controls_shown;
        let motion = if shown {
            Anim::new(Curve::tween(0.14, Easing::EASE_OUT))
        } else {
            Anim::new(Curve::tween(0.16, Easing::EASE_IN))
        };
        // Animate the 112px control bar itself, not a full-video group: a partial-opacity group
        // around the whole picture would add an offscreen composite every frame.
        overlay = overlay
            .opacity(if shown { 1.0 } else { 0.0 })
            .opacity_motion(motion)
            .offset(0.0, if shown { 0.0 } else { 10.0 })
            .offset_motion(motion);
        if !shown {
            overlay = overlay.inert();
        }
        media =
            media.child(col().absolute(0.0, 0.0).w_full().h_full().justify_end().child(overlay));
    }
    if !fullscreen {
        media = media.radius(tok::radius::MD).clip_rounded(tok::radius::MD);
    }
    let card = if fullscreen {
        col().w(width).child(media)
    } else {
        col()
            .key("viewer-card")
            .w(width + 16.0)
            .fill(t.card)
            .radius(tok::radius::LG)
            .clip_rounded(tok::radius::LG)
            .on_press(|_: &mut State| {})
            .child(col().padding(8.0).child(media))
    };
    if fullscreen {
        return col()
            .key("viewer-player-space")
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .center()
            .child(card);
    }
    let (previous, next) = s.viewer_neighbors();
    let player_row = col()
        .key("viewer-player-row")
        .grow(1.0)
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .child(row().grow(1.0).w_full().min_h(0.0).center_y().justify_center().child(card))
        .child(
            row()
                .key("viewer-player-arrows")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .center_y()
                .justify_between()
                .px(10.0)
                .child(viewer_arrow(kit, previous, false))
                .child(viewer_arrow(kit, next, true)),
        );
    let mut panel = col()
        .key("viewer-trim-panel")
        .w_full()
        .px(VIEWER_TIMELINE_PADDING)
        .pt(8.0)
        .pb(10.0)
        .gap(4.0)
        .fill(t.card)
        .border_sides([1.0, 0.0, 0.0, 0.0], t.card_border)
        .on_press(|_: &mut State| {});
    let mut toolbar = row()
        .key("viewer-timeline-toolbar")
        .w_full()
        .h(34.0)
        .center_y()
        .gap(8.0)
        .child(viewer_audio_trigger(kit, s, clip));
    if !trimming {
        toolbar = toolbar.child(viewer_footer_actions(kit, s));
    }
    panel = panel
        .child(toolbar)
        .child(
            el().key("viewer-timeline-divider")
                .w_full()
                .h(1.0)
                .fill(t.text.alpha(0.14))
                .a11y_hidden(),
        )
        .child(viewer_timeline(t, kit, s, cx, clip, ready));
    if trimming {
        let (edge, fraction, is_start) = match (s.viewer_trim_edge, s.edits.as_ref()) {
            (Some(is_start), Some(edits)) => {
                let edge = if is_start { edits.trim_start } else { edits.trim_end };
                let fraction = (edge / duration.max(f64::EPSILON)).clamp(0.0, 1.0) as f32;
                (edge, fraction, is_start)
            }
            _ => (position, 0.0, true),
        };
        panel = panel.child(viewer_trim_time(kit, edge, fraction, is_start));
    }
    let footer = col().key("viewer-player-footer").w_full().child(panel);
    col()
        .key("viewer-player")
        .grow(1.0)
        .w_full()
        .min_h(0.0)
        .on_pointer_move_local(|s: &mut State, _p, tx| s.reveal_viewer_controls(tx))
        .child(player_row)
        .child(footer)
}

fn viewer_trim_time(kit: &Kit, seconds: f64, fraction: f32, is_start: bool) -> El {
    let pill = row()
        .key("viewer-trim-time")
        .center_y()
        .px(10.0)
        .py(3.0)
        .radius(tok::radius::SM)
        .fill(Color::BLACK.alpha(0.7))
        .child(text(trim_time_label(seconds)).font(MONO).color(kit.c.text_accent));
    let mut line = row().w_full().h(34.0).center_y();
    if is_start {
        line = line.child(el().w_frac(fraction)).child(pill);
    } else {
        line = line.justify_end().child(pill).child(el().w_frac((1.0 - fraction).max(0.0)));
    }
    line
}

fn trim_time_label(seconds: f64) -> String {
    let total = seconds.max(0.0);
    let minutes = (total / 60.0).floor() as u64;
    let rest = total - minutes as f64 * 60.0;
    format!("{minutes}:{rest:04.1}")
}

fn viewer_footer_actions(kit: &Kit, s: &State) -> El {
    let mut actions =
        row().key("viewer-footer-actions").grow(1.0).justify_end().gap(8.0).center_y().child(
            Button::new("Open in Editor")
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Regular)
                .icon(&rune_theme_opencode::icons::EDIT)
                .disabled(s.connection != Connection::Ready)
                .on_press(State::edit_clip)
                .build(kit)
                .key("viewer-edit"),
        );
    if s.viewer_trim_dirty {
        actions = actions.child(
            Button::new("Save trim")
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Small)
                .disabled(s.viewer_trim_job_running())
                .on_press(State::ask_save_trim)
                .build(kit)
                .key("viewer-save-edits"),
        );
    }
    actions
}

fn viewer_save_trim_dialog(kit: &Kit, layer: &mut Vec<El>) {
    let actions = row()
        .gap(8.0)
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .on_press(State::close_save_trim_dialog)
                .build(kit)
                .key("viewer-save-cancel"),
        )
        .child(
            Button::new("Update this clip")
                .variant(ButtonVariant::Outline)
                .on_press(State::update_viewer_clip)
                .build(kit)
                .key("viewer-save-update"),
        )
        .child(
            Button::new("Save as new clip")
                .variant(ButtonVariant::Outline)
                .on_press(State::save_as_new_clip)
                .build(kit)
                .key("viewer-save-new"),
        );
    Dialog::new("viewer-save-dialog", "Save trimmed clip")
        .description("Update edits this video. New clip keeps the original.")
        .width(420.0)
        .fit()
        .open(true)
        .on_close(State::close_save_trim_dialog)
        .footer(actions)
        .build(kit, layer);
}

fn viewer_progress_dialog(
    kit: &Kit,
    key: &str,
    title: &str,
    label: &str,
    progress: f64,
    layer: &mut Vec<El>,
) {
    let value = if progress.is_finite() { progress.clamp(0.0, 1.0) } else { 0.0 } as f32;
    let body = col().w_full().px(16.0).pb(16.0).child(
        Progress::new(Some(value))
            .label(label)
            .show_value()
            .build(kit)
            .key(format!("{key}-progress")),
    );
    Dialog::new(format!("{key}-dialog"), title)
        .width(380.0)
        .fit()
        .open(true)
        .close_button(false)
        .close_disabled(true)
        .child(body)
        .build(kit, layer);
}

fn viewer_arrow(kit: &Kit, clip: Option<&ClipSummary>, forward: bool) -> El {
    use rune_theme_opencode::icons;
    let (label, key, icon) = if forward {
        ("Next clip", "viewer-next", &icons::CHEVRON_RIGHT)
    } else {
        ("Previous clip", "viewer-previous", &icons::CHEVRON_LEFT)
    };
    let id = clip.map(|clip| clip.clip_id.clone());
    el().on_press(|_: &mut State| {}).child(
        IconButton::new(icon)
            .help(label)
            .control_size(ControlSize::Large)
            .variant(IconButtonVariant::Neutral)
            .disabled(id.is_none())
            .on_press(move |s: &mut State| {
                if let Some(id) = &id {
                    let show_details = s.viewer_details;
                    s.open_viewer(id.clone());
                    s.viewer_details = show_details;
                }
            })
            .build(kit)
            .key(key),
    )
}

struct ClipFacts {
    date: String,
    duration: String,
    file_size: String,
}

fn clip_facts(clip: &ClipSummary) -> ClipFacts {
    let date = i64::try_from(clip.created_at_unix)
        .ok()
        .filter(|time| *time != 0)
        .and_then(|time| chrono::DateTime::from_timestamp(time, 0))
        .map_or_else(|| "Unknown".into(), |time| time.format("%d %b %Y, %H:%M UTC").to_string());
    let duration = if clip.duration_seconds > 0.0 {
        duration_label(clip.duration_seconds)
    } else {
        "Unknown".into()
    };
    ClipFacts { date, duration, file_size: bytes_label(clip.size_bytes) }
}

fn clip_details(t: &tok::Theme, kit: &Kit, clip: &ClipSummary) -> El {
    let facts = clip_facts(clip);
    let details = DescriptionList::new()
        .key("clip-details")
        .control_size(ControlSize::Small)
        .layout(DescriptionListLayout::Stacked)
        .label("Clip details")
        .item("Game", clip.game.as_deref().unwrap_or("Unknown"))
        .item("Recorded", facts.date)
        .item("Duration", facts.duration)
        .item("File size", facts.file_size)
        .build(kit);
    col()
        .key("clip-details")
        .padding(16.0)
        .gap(12.0)
        .child(text("Clip details").font(type_::TITLE).color(t.text))
        .child(details)
        .child(
            Button::new("Open Folder")
                .disabled(!std::path::Path::new(&clip.path).is_absolute())
                .on_press(State::open_clip_folder)
                .build(kit)
                .key("viewer-open-folder"),
        )
}

/// The smallest the window may become.
pub const MIN_WINDOW: (f32, f32) = (760.0, 520.0);

// ------------------------------------------------------------------ title bar

/// The app's strip under the window's title bar: the mark, the recording controls and the
/// state of the buffer. The empty part of the band moves the window, and a double press there
/// maximizes it, as a title bar does.
fn title_bar(t: &tok::Theme, kit: &Kit, s: &State, cx: &Cx<State>, overlays: &mut Vec<El>) -> El {
    let insets = cx.chrome_insets();
    if s.view == View::Editor {
        let clip = s.selected();
        let title = clip.map(clip_title).unwrap_or_else(|| "Untitled clip".into());
        let meta = clip.map_or_else(
            || "No clip selected".into(),
            |clip| {
                let mut parts = Vec::new();
                if let Some(game) = &clip.game {
                    parts.push(game.clone());
                }
                parts.push(format!("{}×{} @ {} fps", clip.width, clip.height, clip.fps));
                parts.push(duration_label(clip.duration_seconds));
                if s.active_draft_id.is_some() {
                    parts.push("Draft".into());
                }
                parts.join(" · ")
            },
        );
        let can_export = s.can_export();
        let compact_header = s.window.0 > 0.0 && s.window.0 < 980.0;
        let title_w = if compact_header { 110.0 } else { 280.0 };
        let leading = row()
            .key("editor-header")
            .h_full()
            .gap(6.0)
            .center_y()
            .child(
                Button::new("Library")
                    .icon(&crate::editor_view::ICON_BACK)
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .help("Back to library")
                    .on_press(|s: &mut State, tx: &mut rune::Tx| s.back_to_library(tx))
                    .build(kit)
                    .key("editor-back")
                    .no_window_drag(),
            )
            .child(
                IconButton::new(&crate::editor_view::ICON_PANEL)
                    .variant(if s.editor.assets_open {
                        IconButtonVariant::Ghost
                    } else {
                        IconButtonVariant::GhostMuted
                    })
                    .control_size(ControlSize::Small)
                    .help(if s.editor.assets_open {
                        "Hide assets panel"
                    } else {
                        "Show assets panel"
                    })
                    .on_press(|s: &mut State| s.editor_toggle_assets())
                    .build(kit)
                    .checked(s.editor.assets_open)
                    .key("editor-toggle-assets")
                    .no_window_drag(),
            )
            .child(el().w(1.0).h(18.0).fill(t.card_border))
            .child(
                col()
                    .min_w(0.0)
                    .max_w(title_w)
                    .gap(0.0)
                    .child(text(title).font(TextStyle::new(13.5, 650.0)).color(t.text).truncate())
                    .child(
                        text(meta)
                            .font(TextStyle::new(10.5, 500.0))
                            .color(t.text_secondary)
                            .truncate(),
                    ),
            );
        let actions = row()
            .key("editor-header-actions")
            .h_full()
            .gap(6.0)
            .center_y()
            .child(
                IconButton::new(&crate::editor_view::ICON_UNDO)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .help("Undo")
                    .disabled(!s.history.can_undo())
                    .on_press(State::undo)
                    .build(kit)
                    .key("editor-undo")
                    .no_window_drag(),
            )
            .child(
                IconButton::new(&crate::editor_view::ICON_REDO)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .help("Redo")
                    .disabled(!s.history.can_redo())
                    .on_press(State::redo)
                    .build(kit)
                    .key("editor-redo")
                    .no_window_drag(),
            )
            .child(
                Button::new(if s.exporting { "Exporting…" } else { "Export" })
                    .icon(&crate::editor_view::ICON_EXPORT)
                    .variant(ButtonVariant::Contrast)
                    .control_size(ControlSize::Small)
                    .disabled(!can_export)
                    .on_press(State::editor_open_export)
                    .build(kit)
                    .key("editor-export")
                    .no_window_drag(),
            );
        let mut right = row().gap(6.0).center_y().child(actions);
        if cfg!(target_os = "linux") {
            right = right.child(window_buttons(kit));
        }
        return WindowTitlebar::from_insets(insets)
            .key("title-bar")
            .height(TITLEBAR_HEIGHT)
            .fill(t.bg)
            .gap(6.0)
            .leading_padding(12.0)
            .trailing_padding(10.0)
            .leading(leading)
            .center(crate::editor_view::aspect_controls(kit, s))
            .trailing(right)
            .build(kit)
            .border_sides([0.0, 0.0, 1.0, 0.0], t.card_border);
    }
    let status = status_copy(t, s);
    let capture = if s.running() {
        s.capture_settings()
    } else {
        s.defaults.as_ref().map(|defaults| &defaults.capture)
    };

    let open = s.recording_menu_open;
    let menu_label = if s.connection == Connection::Offline {
        "Offline"
    } else if s.running() {
        "Recording"
    } else if s.status() == CaptureStatus::Failed {
        "Recording failed"
    } else {
        "Choose game window"
    };
    let tab = toolbar_tab(
        t,
        "bar-recording-tab",
        open,
        Button::new(format!("Recording menu, {menu_label}"))
            .label_with({
                let label = menu_label.to_owned();
                move |font, ink| {
                    row()
                        .gap(7.0)
                        .center_y()
                        .child(dot(status.color))
                        .child(text(label).font(font).color(ink))
                }
            })
            .variant(ButtonVariant::Ghost)
            .on_press(State::toggle_recording_menu)
            .build(kit)
            .expanded(open)
            .key("bar-recording-menu")
            .no_window_drag(),
    );
    let replay = replay_control(t, kit, s, capture.map(|capture| capture.replay_seconds), overlays);
    let quality = capture.map(|capture| quality_control(t, kit, s, capture, overlays));
    let session = capture.is_some_and(|capture| capture.mode.is_session());

    // The status bar carries the recording menus and the window's own buttons; the live
    // buffer and save controls stay on the page that owns them.
    let mut right = row().gap(2.0).center_y();
    if cfg!(target_os = "linux") {
        right = right.child(window_buttons(kit));
    }

    let mut tabs = vec![tab];
    // Full session mode has no replay buffer, length, or save key; keeping the replay menu
    // visible there would offer controls that cannot apply.
    if !session {
        tabs.push(replay);
    }
    tabs.extend(quality);
    // The brand mark is centred in the sidebar's column and the first toolbar tab starts at
    // the sidebar/workspace border, so open menus stay inside the workspace instead of
    // overlapping the rail.
    let leading = el().w(NAV_WIDTH).h_full().center().child(brand_mark());
    WindowTitlebar::from_insets(insets)
        .key("title-bar")
        .height(TITLEBAR_HEIGHT)
        .fill(t.bg)
        .gap(0.0)
        .leading_padding(0.0)
        .trailing_padding(10.0)
        .leading(leading)
        .tabs(row().gap(0.0).children(tabs))
        .trailing(right)
        .build(kit)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.card_border)
}

/// The window's own buttons: the borderless window has no compositor frame to draw them.
fn window_buttons(kit: &Kit) -> El {
    let button = |label: &'static str, key: &'static str| {
        Button::new(label)
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .build(kit)
            .key(key)
            .no_window_drag()
    };
    row()
        .gap(2.0)
        .center_y()
        .child(
            button("–", "window-minimize")
                .on_press(|_: &mut State, tx: &mut rune::Tx| tx.minimize()),
        )
        .child(
            button("▢", "window-maximize")
                .on_press(|_: &mut State, tx: &mut rune::Tx| tx.toggle_maximized()),
        )
        .child(
            button("✕", "window-close")
                .on_press(|_: &mut State, tx: &mut rune::Tx| tx.close_window()),
        )
}

fn quality_control(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    capture: &laqtah_contract::CaptureSettings,
    overlays: &mut Vec<El>,
) -> El {
    let open = s.quality_menu_open;
    let quality = capture.quality;
    let trigger = Button::new(format!("{} · {}", resolution_label(quality), fps_label(quality)))
        .help("Change recording quality")
        .variant(ButtonVariant::Ghost)
        .on_press(|s: &mut State| {
            s.quality_menu_open = !s.quality_menu_open;
            s.settings_menu = None;
        })
        .build(kit)
        .expanded(open)
        .key("bar-quality-menu")
        .no_window_drag();
    let tab = toolbar_tab(t, "bar-quality-tab", open, trigger);
    if !open {
        return tab;
    }

    let panel_index = overlays.len();
    let preset = quality_preset_select(
        kit,
        s,
        "bar-quality-preset",
        capture,
        SelectAppearance::Field,
        overlays,
    );
    let [resolution, fps] = quality_selects(
        kit,
        s,
        (["bar-resolution", "bar-fps"], SelectAppearance::Field),
        quality,
        overlays,
    );
    let codec = codec_select(kit, s, "bar-codec", SelectAppearance::Field, capture.codec, overlays);
    let encoder =
        encoder_select(kit, s, "bar-encoder", SelectAppearance::Field, capture.encoder, overlays);
    let bitrate = bitrate_select(
        kit,
        s,
        "bar-bitrate",
        SelectAppearance::Field,
        capture.video_bitrate_kbps,
        overlays,
    );
    let panel = col()
        .key("quality-menu")
        .role("dialog")
        .label("Recording quality")
        .focus_return("bar-quality-menu")
        .modal(true, State::close_quality_menu)
        .w(380.0)
        .padding(12.0)
        .gap(8.0)
        .fill(t.card)
        .corners([0.0, 0.0, tok::radius::LG, tok::radius::LG])
        .border_sides([0.0, 1.0, 1.0, 1.0], t.card_border)
        .child(settings_row(t, "Quality preset", preset))
        .child(settings_row(t, "Resolution", resolution))
        .child(settings_row(t, "Frame rate", fps))
        .child(settings_row(t, "Codec", codec))
        .child(settings_row(t, "Encoder", encoder))
        .child(settings_row(t, "Video bitrate", bitrate));
    overlays.insert(
        panel_index,
        rune_kit::popover::anchored(
            kit,
            panel,
            "bar-quality-tab",
            rune_kit::Placement::BottomStart,
            0.0,
        ),
    );
    tab
}

fn toolbar_tab(t: &tok::Theme, key: &'static str, open: bool, trigger: El) -> El {
    // Leave the toolbar's one-point divider outside the hover fill.
    let trigger = trigger.h(TITLEBAR_HEIGHT - 1.0).px(14.0).radius(0.0);
    let tab = row().key(key).h_full().items_start().child(trigger);
    if open { tab.fill(t.card).border_sides([0.0, 1.0, 0.0, 1.0], t.card_border) } else { tab }
}

fn replay_control(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    duration: Option<u32>,
    overlays: &mut Vec<El>,
) -> El {
    let open = s.replay_menu_open;
    let desktop = s.desktop.as_ref();
    let displayed_shortcuts = s.displayed_shortcuts();
    let primary_shortcut =
        displayed_shortcuts.iter().find(|shortcut| shortcut.is_primary()).cloned();
    let shortcut = primary_shortcut.as_ref().map(|shortcut| shortcut.trigger.as_str());
    let duration_text = duration.map(|seconds| duration_label(f64::from(seconds)));
    let label =
        duration_text.as_ref().map_or_else(|| "Replay".into(), |time| format!("Replay {time}"));
    let accessible_label = shortcut
        .map_or_else(|| format!("{label}, save key unassigned"), |key| format!("{label}, {key}"));
    let displayed_keys = shortcut.map_or_else(Vec::new, |key| {
        key.parse::<rune::Shortcut>().map_or_else(|_| vec![key.to_owned()], |key| key.keycaps())
    });
    let keycaps = (!displayed_keys.is_empty()).then(|| {
        Keybind::new(&displayed_keys)
            .build(kit)
            .key("replay-keycaps")
            .opacity(if shortcut.is_some() { 1.0 } else { 0.5 })
    });
    let trigger = Button::new(accessible_label)
        .label_with(move |font, ink| {
            row().gap(6.0).center_y().children(keycaps).child(text(label).font(font).color(ink))
        })
        .help("Replay settings")
        .variant(ButtonVariant::Ghost)
        .on_press(State::toggle_replay_menu)
        .build(kit)
        .expanded(open)
        .key("bar-replay-trigger")
        .no_window_drag();
    let tab = toolbar_tab(t, "bar-replay-tab", open, trigger);
    if !open {
        return tab;
    }

    let panel_index = overlays.len();
    let duration_control = if let Some(seconds) = duration {
        recording_select(
            kit,
            s,
            ("bar-replay-length", "Replay length", SelectAppearance::Field),
            s.capabilities.as_ref().map_or_else(Vec::new, replay_options),
            RecordingChange::ReplaySeconds(seconds),
            duration_text.unwrap_or_default(),
            overlays,
        )
    } else {
        text("Unavailable").font(type_::BODY).color(t.text_secondary)
    };
    let pending = desktop.is_some_and(|status| status.shortcut_pending);
    let capturing = s.capturing_primary_shortcut();
    let field_keys = s
        .replay_shortcut_modifiers
        .filter(|_| capturing)
        .map_or(displayed_keys, rune::modifier_keycaps);
    let field_label = if capturing { "Press shortcut" } else { "Record shortcut" };
    let field_keycaps = (!field_keys.is_empty()).then(|| Keybind::new(&field_keys).build(kit));
    let control = Button::new(format!(
        "Save replay shortcut, {}",
        if field_keys.is_empty() { field_label.to_owned() } else { field_keys.join(" ") }
    ))
    .variant(ButtonVariant::Outline)
    .help("Click to record a shortcut. Press Esc while recording to clear it.")
    .disabled(s.connection != Connection::Ready || pending)
    .label_with(move |font, ink| {
        field_keycaps.unwrap_or_else(|| text(field_label).font(font).color(ink))
    })
    .on_press(State::begin_replay_shortcut_capture)
    .build(kit)
    .on_physical_input(|s: &mut State, event, _| s.capture_replay_shortcut(event))
    .key("replay-configure-key")
    .w(218.0)
    .h(32.0)
    .justify_start();

    let mut shortcut_summary = col().key("replay-shortcut-list").w_full().gap(4.0).px(12.0);
    for (index, shortcut) in displayed_shortcuts.iter().take(4).enumerate() {
        let keys = shortcut
            .trigger
            .parse::<rune::Shortcut>()
            .map_or_else(|_| vec![shortcut.trigger.clone()], |key| key.keycaps());
        shortcut_summary = shortcut_summary.child(
            row()
                .key(format!("replay-shortcut-{index}"))
                .w_full()
                .gap(8.0)
                .center_y()
                .child(Keybind::new(&keys).build(kit))
                .child(
                    text(shortcut_length_label(shortcut.seconds))
                        .font(CAPTION)
                        .color(t.text_secondary),
                ),
        );
    }
    if displayed_shortcuts.len() > 4 {
        shortcut_summary = shortcut_summary.child(
            text(format!("+{} more keys", displayed_shortcuts.len() - 4))
                .font(CAPTION)
                .color(t.text_secondary),
        );
    }

    let mut panel = col()
        .key("replay-menu")
        .role("dialog")
        .label("Replay settings")
        .focus_return("bar-replay-trigger")
        .modal(true, State::close_replay_menu)
        .w(380.0)
        .padding(12.0)
        .gap(8.0)
        .fill(t.card)
        .corners([0.0, 0.0, tok::radius::LG, tok::radius::LG])
        .border_sides([0.0, 1.0, 1.0, 1.0], t.card_border)
        .child(settings_row(t, "Replay length", duration_control))
        .child(settings_row(t, "Shortcut", control));
    if !displayed_shortcuts.is_empty() {
        panel = panel.child(shortcut_summary);
    }
    panel = panel.child(
        row().justify_end().child(
            Button::new("Desktop shortcuts")
                .variant(ButtonVariant::Ghost)
                .disabled(s.connection != Connection::Ready || pending)
                .on_press(State::configure_shortcut)
                .build(kit)
                .key("replay-desktop-shortcuts"),
        ),
    );
    if let Some(error) = &s.replay_shortcut_error {
        panel = panel.child(settings_message(error, tok::accent(2, true)));
    }
    if pending {
        panel = panel.child(settings_message("Waiting for desktop approval…", t.text_secondary));
    }
    if let Some(error) = desktop.and_then(|status| status.shortcut_error.as_deref()) {
        panel = panel.child(settings_message(error, tok::accent(2, true)));
    }
    overlays.insert(
        panel_index,
        rune_kit::popover::anchored(
            kit,
            panel,
            "bar-replay-tab",
            rune_kit::Placement::BottomStart,
            0.0,
        ),
    );
    tab
}

fn recording_menu(t: &tok::Theme, kit: &Kit, s: &State, overlays: &mut Vec<El>) -> El {
    let status = status_copy(t, s);
    let capture = if s.running() {
        s.capture_settings()
    } else {
        s.defaults.as_ref().map(|defaults| &defaults.capture)
    };
    let session = capture.is_some_and(|capture| capture.mode.is_session());
    let mut content = col().gap(8.0).padding(12.0).w(380.0).child(
        row()
            .gap(8.0)
            .center_y()
            .child(dot(status.color))
            .child(text(&status.title).font(type_::TITLE).color(t.text).grow(1.0).truncate()),
    );
    if let Some(detail) = status
        .detail
        .filter(|detail| s.notice.as_ref().is_none_or(|notice| notice.message != *detail))
    {
        content = content.child(settings_message(&detail, status.color));
    }
    if s.running()
        && let Some(capture) = &s.capture
    {
        content = content.child(
            text(session_line(capture))
                .font(CAPTION)
                .color(t.text_secondary)
                .key("recording-session-line"),
        );
    }
    if let Some(capture) = capture {
        content = content.child(quick_capture_mode(t, kit, s, capture, overlays));
        if session
            && !s.running()
            && let Some(warning) = session_disk_warning_copy(
                capture,
                s.capabilities.as_ref().and_then(|caps| caps.memory.as_ref()),
            )
        {
            content = content.child(settings_message(&warning, tok::accent(3, true)));
        }
    }
    if !session && s.connection != Connection::Offline {
        content =
            content.child(settings_row(t, "Save length", save_length_control(kit, s, overlays)));
    }
    if session && s.running() {
        content = content.child(settings_message(
            "The full session is written continuously. Stop recording to finish and save it.",
            t.text_secondary,
        ));
    }
    if !s.running() && s.connection != Connection::Offline {
        content = content.child(
            Button::new(if capture.is_some_and(|capture| capture.target_id == "portal") {
                "Choose window…"
            } else if session {
                "Start session"
            } else {
                "Start recording"
            })
            .variant(ButtonVariant::Contrast)
            .disabled(
                !s.can_start()
                    || s.settings_saving
                    || capture.is_none_or(|capture| capture.target_id.is_empty()),
            )
            .on_press(State::start)
            .build(kit)
            .key("quick-start")
            .w_full(),
        );
    }
    let mut actions = row().gap(8.0).center_y();
    if s.connection == Connection::Offline {
        actions = actions.child(Button::new("Retry connection").on_press(State::retry).build(kit));
    } else if s.running() {
        actions = actions.child(
            Button::new(if session { "Stop session" } else { "Stop recording" })
                .disabled(!s.can_stop())
                .on_press(State::stop)
                .build(kit)
                .key("quick-stop"),
        );
        if !session {
            actions = actions.child(
                Button::new(if matches!(s.pending, Some(Pending::Save)) {
                    "Saving…".to_string()
                } else {
                    format!("Save replay · {}", save_length_label(s.save_length_seconds()))
                })
                .variant(ButtonVariant::Contrast)
                .disabled(!s.can_save())
                .on_press(State::save)
                .build(kit)
                .key("quick-save"),
            );
        }
    }
    content = content.child(
        actions.child(el().grow(1.0)).child(
            Button::new("Manage audio")
                .on_press(|s: &mut State| {
                    s.select_settings_section(SettingsSection::Audio);
                    s.show(View::Settings);
                })
                .build(kit)
                .key("quick-manage-audio"),
        ),
    );
    content
        .key("recording-menu")
        .role("dialog")
        .label("Recording")
        .focus_return("bar-recording-menu")
        .modal(true, State::close_recording_menu)
        .fill(t.card)
        .corners([0.0, 0.0, tok::radius::LG, tok::radius::LG])
        .border_sides([0.0, 1.0, 1.0, 1.0], t.card_border)
}

/// The persisted save lengths offered next to the Save button.
pub(crate) const SAVE_LENGTH_CHOICES: [(&str, Option<u32>); 4] = [
    ("Full buffer", None),
    ("Last 30 s", Some(30)),
    ("Last 60 s", Some(60)),
    ("Last 120 s", Some(120)),
];

/// The chosen save length, in the short form the Save button and the select show.
pub(crate) fn save_length_label(seconds: Option<u64>) -> String {
    SAVE_LENGTH_CHOICES
        .iter()
        .find(|(_, value)| value.map(u64::from) == seconds)
        .map_or_else(|| "Full buffer".into(), |(label, _)| (*label).into())
}

/// The compact length shown next to one configured save key.
pub(crate) fn shortcut_length_label(seconds: Option<u32>) -> String {
    seconds.map_or_else(|| "Full buffer".into(), |seconds| format!("{seconds} s"))
}

fn save_length_control(kit: &Kit, s: &State, overlays: &mut Vec<El>) -> El {
    const KEY: &str = "save-length";
    let labels: Vec<&str> = SAVE_LENGTH_CHOICES.iter().map(|(label, _)| *label).collect();
    let current = s.save_length_seconds();
    let selected = SAVE_LENGTH_CHOICES
        .iter()
        .find(|(_, value)| value.map(u64::from) == current)
        .map(|(label, _)| *label);
    Select::new(KEY, &labels)
        .appearance(SelectAppearance::Field)
        .width(218.0)
        .label("Save length")
        .current(selected)
        .placeholder(save_length_label(current))
        .disabled(s.connection != Connection::Ready || s.settings_saving)
        .open(s.settings_menu.as_deref() == Some(KEY))
        .on_toggle(|s: &mut State| {
            s.settings_menu = (s.settings_menu.as_deref() != Some(KEY)).then(|| KEY.to_string());
        })
        .on_close(|s: &mut State| s.settings_menu = None)
        .on_choose(move |s: &mut State, choice, _| {
            s.settings_menu = None;
            if let Some((_, seconds)) =
                SAVE_LENGTH_CHOICES.iter().find(|(label, _)| *label == choice)
            {
                s.set_save_length(*seconds);
            }
        })
        .build(kit, overlays)
}

fn quick_capture_mode(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    capture: &laqtah_contract::CaptureSettings,
    overlays: &mut Vec<El>,
) -> El {
    let targets = s.capabilities.as_ref().map_or(&[][..], |caps| caps.capture_targets.as_slice());
    let game = capture.target_id == "portal";
    let selected = targets.iter().find(|target| target.id == capture.target_id);
    let title = if game {
        "Game window".into()
    } else {
        selected.map(quick_target_label).unwrap_or_else(|| {
            if capture.target_id.is_empty() {
                "Choose a capture mode".into()
            } else {
                capture.target_id.clone()
            }
        })
    };
    let mut mode = col()
        .gap(6.0)
        .child(text(title).font(type_::LABEL).color(t.text).wrap())
        .padding(12.0)
        .radius(tok::radius::MD)
        .fill(t.bg);
    if game && !s.running() {
        mode = mode.child(
            text("Choose your game in the desktop picker when you start.")
                .font(CAPTION)
                .color(t.text_secondary)
                .wrap(),
        );
    }
    let mut result = col().gap(6.0).child(mode);
    if s.running() {
        return result;
    }
    let displays: Vec<_> = targets.iter().filter(|target| is_full_screen_target(target)).collect();
    let portal =
        targets.iter().find(|target| target.kind == laqtah_contract::CaptureTargetKind::Portal);
    let display = displays
        .iter()
        .copied()
        .find(|target| s.last_screen_target.as_deref() == Some(&target.id))
        .or_else(|| displays.first().copied());
    let (label, next_icon, next) = if game || portal.is_none() {
        ("Switch to Screen Recording", &rune_theme_opencode::icons::MONITOR, display)
    } else {
        ("Switch to Game Window", &rune_theme_opencode::icons::OUTLINE_VIDEO, portal)
    };
    if let Some(next) = next.filter(|next| next.id != capture.target_id) {
        let id = next.id.clone();
        result = result.child(
            Button::new(label)
                .icon(next_icon)
                .variant(ButtonVariant::Outline)
                .disabled(!s.can_change_capture())
                .on_press(move |s: &mut State| {
                    s.change_recording(RecordingChange::Target(id.clone()))
                })
                .build(kit)
                .key("quick-switch-capture")
                .w_full()
                .center(),
        );
    }
    if !game && displays.len() > 1 {
        let options = displays
            .into_iter()
            .map(|target| (target.label.clone(), RecordingChange::Target(target.id.clone())))
            .collect();
        result = result.child(settings_row(
            t,
            "Display",
            recording_select(
                kit,
                s,
                ("quick-display", "Display", SelectAppearance::Field),
                options,
                RecordingChange::Target(capture.target_id.clone()),
                "Choose a display".into(),
                overlays,
            ),
        ));
    }
    result
}

fn is_full_screen_target(target: &laqtah_contract::CaptureTarget) -> bool {
    target.kind == laqtah_contract::CaptureTargetKind::Monitor
        && (target.id == "screen"
            || (target.native_width.is_some()
                && target.native_height.is_some()
                && !target.id.starts_with('/')))
}

fn quick_target_label(target: &laqtah_contract::CaptureTarget) -> String {
    use laqtah_contract::CaptureTargetKind::*;
    match target.kind {
        Portal => "Game window (desktop picker)".into(),
        Monitor if target.id == "screen" || target.native_width.is_some() => {
            format!("Full screen · {}", target.label)
        }
        _ => target.label.clone(),
    }
}

/// The app's mark, where a window's own icon sits.
fn brand_mark() -> El {
    // Laqtah's own mark: the accent square with the lens dot, drawn rather than borrowed from
    // a generic icon set.
    el().w(24.0)
        .h(24.0)
        .radius(7.0)
        .fill(tok::accent(0, true))
        .center()
        .child(el().w(9.0).h(9.0).radius(4.5).fill(Color::WHITE))
}

// ------------------------------------------------------------------ shell

fn sidebar(t: &tok::Theme, kit: &Kit, s: &State) -> El {
    use rune_theme_opencode::icons;

    Sidebar::new()
        .label("Workspace")
        .inset(6.0)
        .header_padding(10.0, 0.0)
        .header(el())
        .row_gap(8.0)
        .child(row().w_full().center().child(nav(kit, s, View::Library, &icons::OUTLINE_VIDEO)))
        .footer(
            col()
                .w_full()
                .items_center()
                .gap(8.0)
                .children(s.library.as_ref().map(|info| storage_indicator(t, kit, info)))
                .child(nav(kit, s, View::Settings, &icons::SETTINGS_GEAR)),
        )
        .build(kit)
        .key("sidebar")
        .role("navigation")
        .label("Workspace")
        .w(NAV_WIDTH)
        .fill(t.bg)
        .border_sides([0.0, 1.0, 0.0, 0.0], t.card_border)
}

fn storage_indicator(t: &tok::Theme, kit: &Kit, info: &crate::state::LibraryInfo) -> El {
    let used = bytes_label(info.used_bytes);
    let limit = storage_limit_label(info.limit_bytes);
    let fraction = match (info.used_bytes, info.limit_bytes) {
        (Some(used), Some(limit)) if limit > 0 => (used as f64 / limit as f64).min(1.0) as f32,
        _ => 0.0,
    };
    let ring = ProgressCircle::new(fraction).size(22.0).build(kit);
    let label = format!("Library storage, {used} used, {limit}");
    Button::new(label.clone())
        .help(label)
        .variant(ButtonVariant::Ghost)
        .label_with({
            let ink = t.text_secondary;
            move |_, _| {
                col()
                    .items_center()
                    .gap(3.0)
                    .min_w(0.0)
                    .child(ring)
                    .child(text(used).font(CAPTION).color(ink).truncate())
                    .child(el().h(1.0).w(28.0).fill(ink.alpha(0.25)))
                    .child(text(limit).font(CAPTION).color(ink).truncate())
            }
        })
        .on_press(|s: &mut State| {
            s.select_settings_section(SettingsSection::Library);
            s.show(View::Settings);
        })
        .build(kit)
        .key("library-storage-indicator")
        .help_side(rune::Side::Right)
        .w_full()
        .h(72.0)
        .px(0.0)
}

fn storage_limit_label(bytes: Option<u64>) -> String {
    match bytes {
        Some(0) => "No limit".into(),
        _ => bytes_label(bytes),
    }
}

fn nav(kit: &Kit, s: &State, target: View, icon: &'static rune::Icon) -> El {
    let active = s.view == target
        || (matches!(s.view, View::Viewer | View::Editor) && target == View::Library);
    IconButton::new(icon)
        .help(target.label())
        .control_size(ControlSize::ExtraLarge)
        .variant(if active { IconButtonVariant::Contrast } else { IconButtonVariant::GhostMuted })
        .on_press(move |s: &mut State, tx: &mut rune::Tx| select_sidebar(s, tx, target))
        .build(kit)
        .checked(active)
        .help_side(rune::Side::Right)
        .on_drag(move |s: &mut State, drag, tx| {
            if drag.phase == Phase::Down {
                select_sidebar(s, tx, target);
            }
        })
        .key(format!("nav-{}", target.label().to_lowercase()))
}

fn select_sidebar(s: &mut State, tx: &mut rune::Tx, target: View) {
    if target == s.view {
        return;
    }
    if target == View::Library && matches!(s.view, View::Viewer | View::Editor) {
        s.back_to_library(tx);
    } else {
        s.show(target);
    }
}

// ------------------------------------------------------------------ library

fn library(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    columns: usize,
    overlays: &mut Vec<El>,
    reduced_motion: bool,
) -> El {
    let offline = s.connection == Connection::Offline;
    let sections = s.library_sections();
    let clip_count = sections
        .iter()
        .flat_map(|(_, entries)| entries.iter())
        .filter(|entry| !entry.is_draft())
        .count();
    let draft_count = sections
        .iter()
        .flat_map(|(_, entries)| entries.iter())
        .filter(|entry| entry.is_draft())
        .count();
    let visible = clip_count + draft_count;
    let count = if s.clips_loaded {
        if draft_count > 0 {
            format!(
                "{} clip{} · {} draft{}",
                clip_count,
                if clip_count == 1 { "" } else { "s" },
                draft_count,
                if draft_count == 1 { "" } else { "s" },
            )
        } else {
            format!("{} clip{}", visible, if visible == 1 { "" } else { "s" })
        }
    } else if offline {
        "Recorder offline".to_string()
    } else {
        "Loading clips…".to_string()
    };
    let toolbar = row()
        .key("library-controls")
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            TextInput::new(&s.library_search)
                .width(Some(164.0))
                .placeholder("Search clips")
                .on_edit(|s: &mut State| &mut s.library_search)
                .on_change(|s: &mut State, tx| {
                    s.stop_hover_preview();
                    s.library_scroll.set(0.0);
                    tx.scroll_to_y("clip-grid", 0.0);
                })
                .build(kit)
                .key("library-search"),
        )
        .child(library_sort_control(kit, s, overlays))
        .child(library_game_control(kit, s, overlays))
        .child(
            Button::new("Favorites")
                .icon(&rune_theme_opencode::icons::CIRCLE_CHECK)
                .variant(if s.library_favorites {
                    ButtonVariant::Contrast
                } else {
                    ButtonVariant::Ghost
                })
                .control_size(ControlSize::Small)
                .help("Show favorites only")
                .on_press(State::toggle_library_favorites)
                .build(kit)
                .key("library-favorites"),
        )
        .child(el().grow(1.0));
    let mut body = col()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .padding(LIBRARY_PADDING)
        .gap(LIBRARY_CARD_GAP)
        .fill(t.bg)
        .child(
            page_header(
                t,
                "Library",
                "Every saved replay and editor draft, filed by date.",
                chip(kit, &count, t.text_secondary).key("library-count"),
            )
            .key("library-header"),
        )
        .child(toolbar);
    let viewer_overlay_open =
        s.view == View::Viewer && !s.viewer_fullscreen && s.selected().is_some();
    if !viewer_overlay_open && let Some(notice) = &s.notice {
        body = body.child(notice_bar(kit, notice));
    }

    if !s.clips_loaded {
        let title = if offline { "Recorder offline" } else { "Loading library" };
        let detail = if offline {
            "The recorder is offline. Reconnect to record new clips."
        } else {
            "Reading the library index…"
        };
        let mut empty = section(t, title)
            .key("library-empty")
            .grow(1.0)
            .child(text(detail).font(type_::BODY).color(t.text_secondary).wrap());
        if offline {
            empty = empty.child(
                text_button(kit, "retry-library", "Retry connection", |s| s.retry()).padding(2.0),
            );
        }
        body = body.child(empty);
    } else if s.clips.is_empty() {
        body = body.child(
            section(t, "No clips yet").key("library-empty").grow(1.0).child(
                text("Open Recording to start the replay buffer and save replays.")
                    .font(type_::BODY)
                    .color(t.text_secondary)
                    .wrap(),
            ),
        );
    } else if sections.is_empty() {
        body = body.child(
            section(t, "No matching clips")
                .key("library-no-matches")
                .grow(1.0)
                .child(
                    text("Clear the search or filters to see every clip and draft.")
                        .font(type_::BODY)
                        .color(t.text_secondary)
                        .wrap(),
                )
                .child(
                    Button::new("Clear filters")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(State::clear_library_filters)
                        .build(kit)
                        .key("library-clear-filters")
                        .padding(2.0),
                ),
        );
    } else {
        body = body.child(date_grouped_library_grid(t, kit, s, &sections, columns, reduced_motion));
    }
    body
}

/// The compact Sort select in the library toolbar.
fn library_sort_control(kit: &Kit, s: &State, overlays: &mut Vec<El>) -> El {
    const KEY: &str = "library-sort-select";
    let select = Select::new(KEY, &LibrarySort::LABELS)
        .icon(&rune_theme_opencode::icons::SLIDERS)
        .appearance(SelectAppearance::Inline)
        .label("Sort clips")
        .current(Some(s.library_sort.label()))
        .open(s.library_menu.as_deref() == Some("sort"))
        .on_toggle(|s: &mut State| {
            s.library_menu = (s.library_menu.as_deref() != Some("sort")).then(|| "sort".into());
            s.settings_menu = None;
        })
        .on_close(|s: &mut State| s.library_menu = None)
        .on_choose(move |s: &mut State, choice, tx| {
            if let Some(sort) = LibrarySort::ALL.iter().copied().find(|sort| sort.label() == choice)
            {
                s.set_library_sort(sort, tx);
            }
        });
    el().key("library-sort").child(select.build(kit, overlays))
}

/// The compact Game select in the library toolbar. Games come from the loaded summaries; the
/// "No game" bucket is always offered and always sits last.
fn library_game_control(kit: &Kit, s: &State, overlays: &mut Vec<El>) -> El {
    const KEY: &str = "library-game-select";
    let mut options = vec![SelectOption::new("all", "All games")];
    for (index, game) in s.library_games().into_iter().enumerate() {
        options.push(SelectOption::new(format!("game-{index}"), game));
    }
    options.push(SelectOption::new("no-game", NO_GAME_LABEL));
    let current = match &s.library_game_filter {
        GameFilter::All => Some("all".to_owned()),
        GameFilter::NoGame => Some("no-game".to_owned()),
        GameFilter::Game(game) => options
            .iter()
            .find(|option| option.label().eq_ignore_ascii_case(game))
            .map(|option| option.id().to_owned()),
    };
    let select = Select::options(KEY, &options)
        .icon(&rune_theme_opencode::icons::FOLDER)
        .appearance(SelectAppearance::Inline)
        .label("Filter by game")
        .current(current.as_deref())
        .open(s.library_menu.as_deref() == Some("game"))
        .on_toggle(|s: &mut State| {
            s.library_menu = (s.library_menu.as_deref() != Some("game")).then(|| "game".into());
            s.settings_menu = None;
        })
        .on_close(|s: &mut State| s.library_menu = None)
        .on_choose(move |s: &mut State, choice, tx| {
            let filter = match choice {
                "all" => GameFilter::All,
                "no-game" => GameFilter::NoGame,
                _ => options
                    .iter()
                    .find(|option| option.id() == choice)
                    .map_or(GameFilter::All, |option| GameFilter::Game(option.label().to_owned())),
            };
            s.set_library_game_filter(filter, tx);
        });
    el().key("library-game-filter").child(select.build(kit, overlays))
}

/// The shared scroll container for the date sections. The `clip-grid` key and the remembered
/// offset are unchanged by the sections.
fn grid_scroll(s: &State) -> El {
    let offset = s.library_scroll.clone();
    col()
        .key("clip-grid")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .gap(LIBRARY_CARD_GAP)
        .scroll(ScrollSpec { stick_bottom: false })
        .on_scroll_offset(move |at| offset.set(at.offset[1]))
}

/// The rows of a card grid, padded to full rows so cards keep their width.
fn library_rows(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    entries: &[LibraryEntry<'_>],
    columns: usize,
    reduced_motion: bool,
) -> Vec<El> {
    let mut rows = Vec::new();
    for row_of_entries in entries.chunks(columns) {
        let mut row = row().w_full().min_w(0.0).gap(LIBRARY_CARD_GAP);
        for entry in row_of_entries {
            let card = match *entry {
                LibraryEntry::Clip(clip) => clip_card(t, kit, s, clip, reduced_motion),
                LibraryEntry::Draft { draft, source } => draft_card(t, kit, s, draft, source),
            };
            row = row.child(col().grow(1.0).min_w(0.0).child(card));
        }
        for _ in row_of_entries.len()..columns {
            row = row.child(el().grow(1.0).min_w(0.0));
        }
        rows.push(row);
    }
    rows
}

/// The library's date sections: a heading and a card grid per section, in viewer order.
fn date_grouped_library_grid(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    sections: &[(String, Vec<LibraryEntry<'_>>)],
    columns: usize,
    reduced_motion: bool,
) -> El {
    let mut grid = grid_scroll(s);
    for (index, (label, entries)) in sections.iter().enumerate() {
        let has_drafts = entries.iter().any(|entry| entry.is_draft());
        let count_label = if has_drafts {
            format!("{} item{}", entries.len(), if entries.len() == 1 { "" } else { "s" })
        } else {
            format!("{} clip{}", entries.len(), if entries.len() == 1 { "" } else { "s" })
        };
        let mut group = col()
            .key(format!("library-date-section-{index}"))
            .w_full()
            .gap(12.0)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(label.as_str())
                            .key(format!("library-date-heading-{index}"))
                            .font(HEADING)
                            .color(t.text)
                            .truncate(),
                    )
                    .child(chip(kit, &count_label, t.text_secondary)),
            )
            .child(col().w_full().min_w(0.0).gap(LIBRARY_CARD_GAP).children(library_rows(
                t,
                kit,
                s,
                entries,
                columns,
                reduced_motion,
            )));
        group = group.min_w(0.0);
        grid = grid.child(group);
    }
    grid
}

/// One standalone editor draft in the library: a dark placeholder, timestamped name, source
/// details and direct actions, visually separate from the recording it edits.
fn draft_card(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    draft: &EditorDraft,
    source: &ClipSummary,
) -> El {
    let id = draft.draft_id.clone();
    let title = draft_title(draft);
    let source_title = clip_title(source);
    let mut details = format!("From {source_title}");
    if let Some(game) = clip_game(source) {
        details = format!("{game} · {details}");
    }
    details = format!("{details} · {}", relative_time(draft.updated_at_unix));
    let picture = el()
        .key(format!("draft-picture-{id}"))
        .w_full()
        .aspect_ratio(16.0 / 9.0)
        .clip_corners([tok::radius::LG, tok::radius::LG, 0.0, 0.0])
        .linear_gradient(std::f32::consts::PI, [(0.0, t.card), (1.0, t.bg)])
        .center()
        .child(
            col()
                .center()
                .gap(4.0)
                .child(
                    rune::icon(&rune_theme_opencode::icons::OUTLINE_VIDEO, 28.0)
                        .color(kit.c.text_accent)
                        .a11y_hidden(),
                )
                .child(text("Draft").font(SUBTITLE).color(t.text))
                .child(text("Continue editing in editor").font(CAPTION).color(t.text_secondary)),
        );
    let open_id = draft.draft_id.clone();
    let open = col()
        .key(format!("draft-open-{id}"))
        .w_full()
        .min_w(0.0)
        .gap(0.0)
        .role("button")
        .label(format!("Open {title} in editor"))
        .focusable(true)
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut State| s.open_draft(open_id.clone()))
        .child(picture)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(3.0)
                .px(11.0)
                .pt(9.0)
                .pb(4.0)
                .child(text(title).font(type_::TITLE).color(t.text).truncate())
                .child(text(details).font(CAPTION).color(t.text_secondary).truncate()),
        );
    let mut footer = row()
        .key(format!("draft-footer-{id}"))
        .w_full()
        .min_w(0.0)
        .min_h(26.0)
        .center_y()
        .gap(6.0)
        .px(11.0)
        .pb(10.0);
    if s.draft_delete_confirm.as_deref() == Some(draft.draft_id.as_str()) {
        footer = footer
            .child(
                text("Delete this draft? You can undo this.").font(CAPTION).color(t.text_secondary),
            )
            .child(el().grow(1.0))
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(State::cancel_delete_draft)
                    .build(kit)
                    .key(format!("draft-delete-cancel-{id}")),
            )
            .child(
                Button::new("Delete")
                    .variant(ButtonVariant::Danger)
                    .control_size(ControlSize::Small)
                    .on_press(State::confirm_delete_draft)
                    .build(kit)
                    .key(format!("draft-delete-confirm-{id}")),
            );
    } else {
        let open_id = draft.draft_id.clone();
        let delete_id = draft.draft_id.clone();
        footer = footer
            .child(
                Button::new("Open in Editor")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .icon(&rune_theme_opencode::icons::EDIT)
                    .on_press(move |s: &mut State| s.open_draft(open_id.clone()))
                    .build(kit)
                    .key(format!("draft-open-editor-{id}")),
            )
            .child(el().grow(1.0))
            .child(
                IconButton::new(&rune_theme_opencode::icons::TRASH)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .help("Delete draft")
                    .on_press(move |s: &mut State| s.ask_delete_draft(delete_id.clone()))
                    .build(kit)
                    .key(format!("draft-delete-{id}")),
            );
    }
    col()
        .key(format!("draft-card-{id}"))
        .w_full()
        .min_w(0.0)
        .gap(0.0)
        .radius(tok::radius::LG)
        .fill(t.card)
        .border(1.0, t.card_border)
        .hover(t.hover)
        .child(open)
        .child(footer)
}

/// One clip in the library's grid: its still, its name and what is in it.
fn clip_card(t: &tok::Theme, kit: &Kit, s: &State, clip: &ClipSummary, reduced_motion: bool) -> El {
    let id = clip.clip_id.clone();
    let hover_id = clip.clip_id.clone();
    let title = clip_title(clip);
    let mut details = relative_time(clip.created_at_unix);
    if let Some(game) = &clip.game {
        details = format!("{game} · {details}");
    }
    if let Some(bytes) = clip.size_bytes {
        details = format!("{details} · {}", bytes_label(Some(bytes)));
    }
    let mut picture = el()
        .key(format!("clip-picture-{id}"))
        .w_full()
        .aspect_ratio(16.0 / 9.0)
        .clip_corners([tok::radius::LG, tok::radius::LG, 0.0, 0.0])
        .fill(t.bg);
    // A ready hover preview replaces the still for the one card under the pointer. A slow or
    // failed decode simply leaves the still in place, with no notice. Reduced motion keeps the
    // still and does not start the moving preview at all.
    let hover_pixels = if reduced_motion { None } else { s.hover_pixels(&clip.clip_id) };
    if let Some(pixels) = hover_pixels {
        picture = picture.child(
            el().key(format!("clip-hover-preview-{id}"))
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .pixels_fit(pixels, SurfaceFit::Fit),
        );
    } else if let Some(image) = s.thumbnails.get(&clip.clip_id) {
        picture = picture.child(
            el().absolute(0.0, 0.0).w_full().h_full().pixels_fit(image.pixels(), SurfaceFit::Fit),
        );
    } else {
        picture = picture.child(
            Skeleton::new()
                .size(0.0, 0.0)
                .radius(0.0)
                .build(kit)
                .absolute(0.0, 0.0)
                .w_full()
                .h_full(),
        );
    }
    const BADGE_INSET: f32 = 6.0;
    let badge = row()
        .key(format!("clip-duration-{id}"))
        .center_y()
        .h(20.0)
        .px(7.0)
        .radius(10.0)
        .fill(Color::BLACK.alpha(0.7))
        .child(
            text(duration_label(clip.duration_seconds))
                .key("time")
                .font(CAPTION)
                .color(Color::WHITE),
        );
    let picture = picture.child(
        el().absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .justify_end()
            .items_end()
            .padding(BADGE_INSET)
            .child(badge),
    );
    let favorite = clip.favorite;
    let favorite_label = if favorite { "Remove from favorites" } else { "Add to favorites" };
    let favorite_id = clip.clip_id.clone();
    let favorite_button = IconButton::new(&ICON_STAR)
        .variant(if favorite { IconButtonVariant::Contrast } else { IconButtonVariant::Neutral })
        .control_size(ControlSize::Small)
        .label(favorite_label)
        .help(favorite_label)
        .pressed(favorite)
        .disabled(s.connection != Connection::Ready)
        .skin_with(move |skin| {
            let icon = if favorite { Color::srgba_u8(246, 196, 83, 255) } else { Color::WHITE };
            let (fill, hover, pressed) = if favorite {
                (
                    Color::srgba_u8(58, 43, 16, 255).alpha(0.82),
                    Color::srgba_u8(83, 62, 21, 255).alpha(0.9),
                    Color::srgba_u8(104, 77, 25, 255).alpha(0.95),
                )
            } else {
                (Color::BLACK.alpha(0.44), Color::BLACK.alpha(0.72), Color::BLACK.alpha(0.82))
            };
            skin.fill(fill)
                .sheen(None)
                .shadows(Vec::new())
                .ring(Some((1.0, Color::WHITE.alpha(0.18))))
                .hover(hover)
                .pressed(pressed)
                .ink(icon)
                .icon(icon)
                .icon_hover(Color::srgba_u8(252, 218, 130, 255))
                .icon_pressed(icon)
                .disabled_opacity(0.38)
        })
        .on_press(move |s: &mut State| s.toggle_favorite(favorite_id.clone()))
        .build(kit)
        .key(format!("clip-favorite-{}", clip.clip_id));
    let picture = picture.child(
        el().absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .justify_end()
            .items_start()
            .padding(BADGE_INSET)
            .child(favorite_button),
    );

    let mut card = col()
        .key(format!("clip-card-{id}"))
        .w_full()
        .min_w(0.0)
        .role("button")
        .label(format!("Open {title}"))
        .focusable(true)
        .gap(0.0)
        .radius(tok::radius::LG)
        .fill(t.card)
        .border(1.0, t.card_border)
        .hover(t.hover)
        .on_press(move |s: &mut State| s.open_viewer(id.clone()));
    if !reduced_motion {
        card = card.hover_delays(HOVER_PREVIEW_DELAY, std::time::Duration::ZERO).on_hover_change(
            move |s: &mut State, inside, _| s.hover_card(inside.then(|| hover_id.clone())),
        );
    }
    card.child(picture).child(
        col()
            .w_full()
            .min_w(0.0)
            .gap(3.0)
            .px(11.0)
            .pt(9.0)
            .pb(11.0)
            .child(text(title).font(type_::TITLE).color(t.text).truncate())
            .child(text(details).font(CAPTION).color(t.text_secondary).truncate()),
    )
}

// ------------------------------------------------------------------ editor

/// The decoded picture of the clip, with a poster frame while the first frame is decoded.
/// `height` gives the box its size; `None` lets it fill the page.
fn picture_area(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    clip: &ClipSummary,
    height: Option<f32>,
) -> El {
    let surface = col().w_full().gap(8.0);
    let mut surface = match height {
        Some(height) => surface
            .h(height)
            .padding(12.0)
            .radius(tok::radius::LG)
            .fill(t.card)
            .border(1.0, t.card_border),
        None => surface.grow(1.0).min_h(0.0),
    };

    // The viewer's picture is transparent around the video, so the library shows through the
    // letterbox instead of a black rectangle. The editor keeps its framed stage.
    let mut stage = el().key("preview-picture").grow(1.0).min_h(0.0).center();
    if height.is_some() {
        stage = stage.radius(tok::radius::MD).clip_rounded(tok::radius::MD).fill(t.bg);
    }
    let native = if s.view == View::Viewer { s.viewer_media.as_ref() } else { None };
    let native_error = native.and_then(|player| match player.state() {
        rune::PlayerState::Failed(message) => Some(message),
        _ => None,
    });
    let pixels = s
        .preview
        .as_ref()
        .and_then(|preview| (preview.pixels().size().0 > 0).then(|| preview.pixels()));
    let poster = s.thumbnails.get(&clip.clip_id).map(|image| image.pixels());
    let error = native_error.or_else(|| s.preview.as_ref().and_then(|preview| preview.error()));
    if let Some(player) = native {
        stage = stage.child(
            el().key("viewer-native-video").w_full().h_full().video(player, SurfaceFit::Fit),
        );
    } else if let Some(pixels) = pixels {
        stage = stage
            .child(el().key("preview-video").w_full().h_full().pixels_fit(pixels, SurfaceFit::Fit));
    } else if let Some(poster) = poster {
        stage = stage.child(
            el().key("preview-poster").w_full().h_full().pixels_fit(poster, SurfaceFit::Fit),
        );
    } else {
        stage = stage.child(
            text(if error.is_some() || s.notice.as_ref().is_some_and(|notice| notice.error) {
                "Preview unavailable"
            } else {
                "Loading preview…"
            })
            .font(type_::BODY)
            .color(t.text_secondary),
        );
    }
    surface = surface.child(stage);
    if let Some(error) = error {
        surface = surface.child(text(error).font(type_::BODY).color(tok::accent(2, true)).wrap());
        if s.view == View::Viewer {
            surface = surface.child(
                row()
                    .gap(8.0)
                    .child(
                        Button::new("Retry playback")
                            .on_press(State::retry_viewer)
                            .build(kit)
                            .key("retry-playback"),
                    )
                    .child(Button::new("Open Folder").on_press(State::open_clip_folder).build(kit)),
            );
        }
    }
    if s.view != View::Viewer {
        surface = surface.child(
            text(format!("{}  ·  {}x{}@{}", clip_title(clip), clip.width, clip.height, clip.fps))
                .font(CAPTION)
                .color(t.text_secondary)
                .truncate(),
        );
    }
    surface
}

fn viewer_timeline(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    cx: &Cx<State>,
    clip: &ClipSummary,
    ready: bool,
) -> El {
    let duration = clip.duration_seconds;
    let lane_width = cx.layout_size("viewer-timeline-lane").map_or(640.0, |size| size[0]);
    let readout = s.sync_viewer_timeline_for_clip(clip, lane_width);
    let aspect = if clip.width > 0 && clip.height > 0 {
        clip.width as f32 / clip.height as f32
    } else {
        16.0 / 9.0
    };
    let cell_count = filmstrip_cell_count(lane_width, aspect);
    let face_height = VIEWER_TIMELINE_HEIGHT - VIEWER_TRIM_RAIL * 2.0;
    let source_frames = readout.source_frames.max(1) as f64;
    let (visible_start, visible_end) = readout.visible_frames;
    let visible_start = visible_start.clamp(0, readout.source_frames) as f64;
    let visible_end = visible_end.clamp(0, readout.source_frames) as f64;
    let visible_span = (visible_end - visible_start).max(f64::EPSILON);
    // Seamless filmstrip: aspect-matched stills without gaps, tiled across the lane.
    let frames =
        row().key("viewer-frames").w_full().h(face_height).mt(VIEWER_TRIM_RAIL).gap(0.0).children(
            (0..cell_count).map(|cell_index| {
                let frame =
                    visible_start + (cell_index as f64 + 0.5) / cell_count as f64 * visible_span;
                let sample = (((frame / source_frames) * VIEWER_FILMSTRIP_SAMPLES as f64).floor()
                    as usize)
                    .min(VIEWER_FILMSTRIP_SAMPLES - 1);
                let mut cell = el()
                    .key(format!("timeline-frame-{cell_index}"))
                    .grow(1.0)
                    .min_w(0.0)
                    .h_full()
                    .fill(t.control_track);
                if let Some(pixels) = s.viewer_strip.as_ref().and_then(|strip| strip.frame(sample))
                    && pixels.size().0 > 0
                {
                    cell = cell.pixels_fit(pixels, SurfaceFit::Fill).opacity(0.9);
                }
                cell
            }),
        );
    let (trim_start, trim_end) =
        s.edits.as_ref().map_or((0.0, duration), |edits| (edits.trim_start, edits.trim_end));
    let waveform = if s.viewer_show_waveform {
        viewer_waveform_layer(s, clip, duration, lane_width, face_height)
    } else {
        None
    };
    let start_px = readout.start_x;
    let end_px = readout.end_x;
    let selection_px = (end_px - start_px).max(0.0);
    // The white end caps sit outside the selected filmstrip, not on top of it.
    let trim_cap = VIEWER_TRIM_CAP.min(selection_px * 0.5);
    let trim_hit = (trim_cap * 2.0).max(28.0);

    let mut trim_dims =
        el().key("viewer-trim-dims").absolute(0.0, 0.0).w_full().h_full().a11y_hidden();
    let mut trim_handles = el().key("viewer-trim-handles").absolute(0.0, 0.0).w_full().h_full();
    if s.edits.is_some() && duration > 0.0 {
        trim_dims = trim_dims
            .child(
                el().absolute(0.0, VIEWER_TRIM_RAIL)
                    .w(start_px)
                    .h(face_height)
                    .fill(Color::BLACK.alpha(0.52)),
            )
            .child(
                el().absolute(end_px, VIEWER_TRIM_RAIL)
                    .w((lane_width - end_px).max(0.0))
                    .h(face_height)
                    .fill(Color::BLACK.alpha(0.52)),
            );
        // The start cap hangs off the start edge, outside the selected image; the end cap
        // hangs off the end edge. Their hit targets reach inward so they stay easy to grab.
        if s.viewer_trim_edge != Some(false) {
            trim_handles = trim_handles.child(
                viewer_trim_handle(
                    kit,
                    "viewer-trim-start",
                    "Trim start",
                    true,
                    trim_start,
                    trim_end,
                    duration,
                    lane_width,
                    trim_cap,
                    trim_hit,
                )
                .absolute(start_px - trim_cap, 0.0),
            );
        }
        if s.viewer_trim_edge != Some(true) {
            trim_handles = trim_handles.child(
                viewer_trim_handle(
                    kit,
                    "viewer-trim-end",
                    "Trim end",
                    false,
                    trim_start,
                    trim_end,
                    duration,
                    lane_width,
                    trim_cap,
                    trim_hit,
                )
                .absolute(end_px + trim_cap - trim_hit, 0.0),
            );
        }
    }
    let playhead_x = readout.playhead_x;
    let line_x = (playhead_x - VIEWER_PLAYHEAD_WIDTH / 2.0)
        .clamp(0.0, (lane_width - VIEWER_PLAYHEAD_WIDTH).max(0.0));
    let knob_width = 10.0;
    let knob_x = (playhead_x - knob_width / 2.0).clamp(0.0, (lane_width - knob_width).max(0.0));
    let playhead_offset = -VIEWER_RULER_GAP;
    let playhead_height = VIEWER_RULER_GAP + VIEWER_TIMELINE_HEIGHT;
    // The timeline playhead is a thick accent line with a top handle over the filmstrip.
    let marker = el()
        .key("viewer-playhead")
        .absolute(0.0, playhead_offset)
        .w_full()
        .h(playhead_height)
        .child(
            el().key("timeline-playhead")
                .absolute(line_x, 0.0)
                .w(VIEWER_PLAYHEAD_WIDTH)
                .h_full()
                .radius(VIEWER_PLAYHEAD_WIDTH / 2.0)
                .fill(kit.c.text_accent),
        )
        .child(
            el().key("timeline-playhead-knob")
                .absolute(knob_x, 0.0)
                .w(knob_width)
                .h(10.0)
                .radius(3.0)
                .fill(kit.c.text_accent),
        );
    // White rails run outside the filmstrip (top and bottom) between the two end caps,
    // forming a rounded casing around the selected image instead of drawing over it.
    let trim_frame = if s.edits.is_some() && duration > 0.0 && selection_px > 0.0 {
        el().key("viewer-trim-frame")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .a11y_hidden()
            .child(
                el().absolute(start_px, 0.0)
                    .w(selection_px)
                    .h(VIEWER_TRIM_RAIL)
                    .fill(kit.c.text_base),
            )
            .child(
                el().absolute(start_px, VIEWER_TIMELINE_HEIGHT - VIEWER_TRIM_RAIL)
                    .w(selection_px)
                    .h(VIEWER_TRIM_RAIL)
                    .fill(kit.c.text_base),
            )
    } else {
        el()
    };
    let mut track = el()
        .key("viewer-timeline-track")
        .absolute(0.0, 0.0)
        .w_full()
        .h(VIEWER_TIMELINE_HEIGHT)
        .radius(13.0)
        .clip_rounded(13.0)
        .border(1.5, t.text.alpha(0.28))
        .fill(t.control_track)
        .child(frames);
    if let Some(waveform) = waveform {
        track = track.child(waveform);
    }
    track = track.child(trim_dims);
    let mut strip =
        el().key("viewer-timeline-lane").w_full().h(VIEWER_TIMELINE_HEIGHT).child(track);
    if s.viewer_trim_edge.is_none() {
        strip = strip.child(marker);
    }
    strip = strip.child(trim_frame).child(trim_handles);
    if ready && duration > 0.0 {
        strip = strip
            .role("slider")
            .label("Playback position")
            .range_value(s.playhead(), 0.0, duration)
            .range_step(5.0)
            .focusable(true)
            .cursor(Cursor::ResizeColumn)
            .on_step(|s: &mut State, steps, _| s.seek(s.playhead() + f64::from(steps) * 5.0))
            .on_step_limit(move |s: &mut State, end, _| s.seek(if end { duration } else { 0.0 }))
            .on_drag(move |s: &mut State, drag, _| {
                let lane_width = drag.w.max(1.0);
                let at = s.viewer_position_at_lane_x(drag.x, lane_width);
                if drag.phase == Phase::Up {
                    s.viewer_scrub = None;
                    if !drag.cancelled() {
                        s.seek(at);
                    } else {
                        let _ = s.sync_viewer_timeline(lane_width);
                    }
                } else {
                    s.viewer_scrub = Some(at);
                    if let Some(player) = &s.viewer_media {
                        player.seek_fast(at);
                    }
                    let _ = s.sync_viewer_timeline(lane_width);
                }
            });
    }
    let mut labels = el().key("viewer-timeline-labels").w_full().h(15.0);
    let mut last_label_right: f32 = 0.0;
    let mut has_end_tick = false;
    for tick in readout.ticks.iter().filter(|tick| tick.major) {
        if tick.x < -8.0 || tick.x > lane_width + 8.0 {
            continue;
        }
        let label = ruler_time_label(frames_to_seconds(tick.frame));
        let approx = label.chars().count() as f32 * 7.2;
        let at = (tick.x - approx / 2.0).clamp(0.0, (lane_width - approx).max(0.0));
        last_label_right = last_label_right.max(at + approx);
        if tick.frame == readout.source_frames {
            has_end_tick = true;
        }
        labels = labels.child(
            el().absolute(at, 0.0)
                .child(text(label).font(MONO).color(t.text_secondary).a11y_hidden()),
        );
    }
    if !has_end_tick && duration.is_finite() && duration > 0.0 {
        let label = ruler_time_label(duration);
        let approx = label.chars().count() as f32 * 7.2;
        let at = (lane_width - approx).max(0.0);
        if at >= last_label_right + 6.0 {
            labels = labels.child(
                el().absolute(at, 0.0)
                    .child(text(label).font(MONO).color(t.text_secondary).a11y_hidden()),
            );
        }
    }
    let mut ticks = el().key("viewer-timeline-ticks").w_full().h(7.0);
    for tick in &readout.ticks {
        let x = tick.x.clamp(0.0, (lane_width - 1.0).max(0.0));
        let h = if tick.major { 7.0 } else { 3.5 };
        ticks = ticks.child(
            el().absolute(x, 7.0 - h).w(1.0).h(h).fill(t.text_secondary.alpha(if tick.major {
                0.66
            } else {
                0.32
            })),
        );
    }
    let ruler = el()
        .key("viewer-timeline-ruler")
        .w_full()
        .h(VIEWER_RULER_HEIGHT)
        .child(col().w_full().h_full().gap(3.0).child(labels).child(ticks));
    col().key("viewer-timeline").w_full().gap(VIEWER_RULER_GAP).child(ruler).child(strip)
}

/// The prepared track whose waveform the viewer overlay should draw and whether it is muted.
fn viewer_waveform_source<'a>(
    s: &'a State,
    clip: &ClipSummary,
) -> Option<(&'a PreparedTrack, bool)> {
    let prepared =
        s.viewer_prepared.as_ref().filter(|prepared| prepared.clip_id == clip.clip_id)?;
    let edits = s.edits.as_ref().filter(|edits| edits.clip_id == clip.clip_id);
    let muted_for = |stream_index: u32| {
        edits
            .and_then(|edits| edits.tracks.iter().find(|track| track.stream_index == stream_index))
            .is_some_and(|track| track.muted)
    };
    if let Some(index) = s.viewer_waveform_track
        && let Some(track) = prepared
            .tracks
            .iter()
            .find(|track| track.stream_index == index && !track.max.is_empty())
    {
        return Some((track, muted_for(index)));
    }
    prepared
        .tracks
        .iter()
        .find(|track| !track.max.is_empty() && !muted_for(track.stream_index))
        .or_else(|| prepared.tracks.iter().find(|track| !track.max.is_empty()))
        .map(|track| (track, muted_for(track.stream_index)))
}

fn viewer_waveform_layer(
    s: &State,
    clip: &ClipSummary,
    duration: f64,
    lane_width: f32,
    face_height: f32,
) -> Option<El> {
    let (track, muted) = viewer_waveform_source(s, clip)?;
    let bars = (lane_width / 1.5).round().clamp(32.0, 600.0) as usize;
    let source_duration = track.duration_seconds.max(duration).max(1e-6);
    let end = duration.max(1e-6);
    let (min_samples, max_samples, rms_samples) = audio_waveform_envelope(
        &track.min,
        &track.max,
        &track.rms,
        source_duration,
        0.0,
        end,
        false,
        bars,
    );
    let mut low_levels = Vec::with_capacity(bars);
    let mut high_levels = Vec::with_capacity(bars);
    let mut rms_levels = Vec::with_capacity(bars);
    for index in 0..bars {
        let low = waveform_display_level(min_samples[index]);
        let high = waveform_display_level(max_samples[index]);
        let peak = high.max(-low);
        low_levels.push(low);
        high_levels.push(high);
        rms_levels.push(waveform_display_level(rms_samples[index]).min(peak).max(0.0));
    }
    let wave_height = 22.0_f32.min(face_height);
    let peak_color = Color::WHITE.alpha(0.42);
    let rms_color = Color::WHITE.alpha(0.92);
    let center_color = Color::WHITE.alpha(0.18);
    let canvas = rune::canvas_with(move |[width, height], _scale| {
        let center_y = height / 2.0;
        rune::Shape::new()
            .fill(waveform_envelope_points(&low_levels, &high_levels, width, height), peak_color)
            .fill(waveform_ribbon_points(&rms_levels, width, height), rms_color)
            .stroke(vec![[0.0, center_y], [width.max(1.0), center_y]], 0.6, center_color)
    })
    .w_full()
    .h(wave_height);
    Some(
        el().key("viewer-waveform")
            .absolute(0.0, VIEWER_TRIM_RAIL + (face_height - wave_height) * 0.5)
            .w_full()
            .h(wave_height)
            .fill(Color::BLACK.alpha(0.32))
            .opacity(if muted { 0.42 } else { 0.96 })
            .inert()
            .a11y_hidden()
            .child(canvas),
    )
}

/// Formats a ruler tick as whole seconds when possible, otherwise with one decimal.
fn ruler_time_label(seconds: f64) -> String {
    let total = seconds.max(0.0);
    let rounded = total.round();
    if (total - rounded).abs() < 0.005 { duration_label(rounded) } else { trim_time_label(total) }
}

/// Number of aspect-matched filmstrip cells that fit across the lane. A 16:9 clip in the
/// 44-point face needs about 78 points per cell; narrow/portrait clips tile more, and the cap
/// keeps the element tree bounded on very wide windows.
fn filmstrip_cell_count(lane_width: f32, aspect: f32) -> usize {
    const MAX_CELLS: usize = 160;
    let aspect = if aspect.is_finite() && aspect > 0.0 { aspect } else { 16.0 / 9.0 };
    let face_height = VIEWER_TIMELINE_HEIGHT - VIEWER_TRIM_RAIL * 2.0;
    let ideal_width = (face_height * aspect).max(12.0);
    if !lane_width.is_finite() || lane_width <= 0.0 {
        return 8;
    }
    ((lane_width / ideal_width).round() as usize).clamp(1, MAX_CELLS)
}

/// One trim edge: a full-height hit target with a white end cap painted outside the image,
/// its own focus and arrow-key stepping, and a drag that moves only that edge through Rune's
/// timeline transaction.
#[allow(clippy::too_many_arguments)]
fn viewer_trim_handle(
    kit: &Kit,
    key: &'static str,
    label: &'static str,
    is_start: bool,
    trim_start: f64,
    trim_end: f64,
    duration: f64,
    lane_width: f32,
    cap: f32,
    hit: f32,
) -> El {
    let value = if is_start { trim_start } else { trim_end };
    let cap_x = if is_start { 0.0 } else { hit - cap };
    let cap_corners = if is_start { [12.0, 0.0, 0.0, 12.0] } else { [0.0, 12.0, 12.0, 0.0] };
    el().key(key)
        .w(hit)
        .h(VIEWER_TIMELINE_HEIGHT)
        .cursor(Cursor::ResizeColumn)
        .role("slider")
        .label(label)
        .range_value(value, 0.0, duration.max(0.1))
        .range_step(0.1)
        .focusable(true)
        .on_step(move |s: &mut State, steps, _| {
            let (start_now, end_now) = match &s.edits {
                Some(edits) => (edits.trim_start, edits.trim_end),
                None => return,
            };
            let delta = f64::from(steps) * 0.1;
            if is_start {
                s.set_viewer_trim(start_now + delta, end_now);
            } else {
                s.set_viewer_trim(start_now, end_now + delta);
            }
            s.show_trim_edge(is_start);
        })
        .on_step_limit(move |s: &mut State, end, _| {
            let (start_now, end_now) = match &s.edits {
                Some(edits) => (edits.trim_start, edits.trim_end),
                None => return,
            };
            let edge = if end { duration } else { 0.0 };
            if is_start {
                s.set_viewer_trim(edge, end_now);
            } else {
                s.set_viewer_trim(start_now, edge);
            }
            s.show_trim_edge(is_start);
        })
        .on_drag(move |s: &mut State, drag, _| match drag.phase {
            Phase::Down => s.begin_viewer_trim_drag(is_start, lane_width),
            Phase::Move => s.drag_viewer_trim(drag.dx, lane_width),
            Phase::Up => s.end_viewer_trim_drag(drag.cancelled()),
        })
        .child(
            row()
                .absolute(cap_x, 0.0)
                .w(cap)
                .h_full()
                .corners(cap_corners)
                .fill(kit.c.text_base)
                .center()
                .child(el().w(2.5).h(12.0).radius(1.25).fill(kit.c.bg_base)),
        )
}

fn viewer_scrubber(kit: &Kit, position: f64, duration: f64, range_start: f64, ready: bool) -> El {
    let max = duration.max(0.1) as f32;
    Slider::new("viewer-seek", position.clamp(0.0, f64::from(max)) as f32)
        .range(0.0..=max)
        .knobless()
        .fill()
        .keyboard_step(5.0)
        .label("Playback position")
        .hide_label()
        .disabled(!ready || duration <= 0.0)
        .on_cancel(|s: &mut State| s.viewer_scrub = None)
        .on_change(move |s: &mut State, value, done| {
            let seconds = s.clamp_viewer_position(range_start + f64::from(value));
            if done {
                s.viewer_scrub = None;
                s.seek(seconds);
            } else {
                s.viewer_scrub = Some(seconds);
                if s.view == View::Viewer && s.viewer_media.is_some() {
                    s.scrub_viewer_fast(seconds);
                }
            }
        })
        .build(kit)
}

fn preview_ready(s: &State) -> bool {
    if s.view == View::Viewer
        && let Some(player) = &s.viewer_media
    {
        return !matches!(
            player.state(),
            rune::PlayerState::Loading | rune::PlayerState::Failed(_)
        );
    }
    s.preview.as_ref().is_some_and(|preview| preview.pixels().size().0 > 0)
}

fn media_icon_button(
    kit: &Kit,
    key: &'static str,
    glyph: &'static Icon,
    label: &'static str,
    enabled: bool,
    on_press: fn(&mut State),
) -> El {
    IconButton::from_el_with(move |ink| rune::icon(glyph, 22.0).color(ink).a11y_hidden())
        .variant(IconButtonVariant::Ghost)
        .side(40.0)
        .label(label)
        .help(label)
        .disabled(!enabled)
        .skin_with(|skin| {
            skin.fill(Color::TRANSPARENT)
                .sheen(None)
                .shadows(Vec::new())
                .ring(None)
                .hover(Color::WHITE.alpha(0.12))
                .pressed(Color::WHITE.alpha(0.18))
                .ink(Color::WHITE)
                .icon(Color::WHITE)
                .icon_hover(Color::WHITE)
                .icon_pressed(Color::WHITE)
                .disabled_opacity(0.32)
        })
        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
            if enabled {
                on_press(s);
            }
            s.reveal_viewer_controls(tx);
        })
        .build(kit)
        .key(key)
}

fn viewer_controls(kit: &Kit, s: &State, clip: &ClipSummary, position: f64, ready: bool) -> El {
    let source_duration = if s.view == View::Viewer {
        s.viewer_media
            .as_ref()
            .and_then(|player| player.duration())
            .filter(|duration| *duration > 0.0)
            .unwrap_or(clip.duration_seconds)
    } else {
        clip.duration_seconds
    };
    // The video controls show the trimmed window: its in point is 0:00.
    let (range_start, duration) = s
        .edits
        .as_ref()
        .map(|edits| (edits.trim_start, edits.trim_end - edits.trim_start))
        .filter(|(start, duration)| start.is_finite() && duration.is_finite() && *duration > 0.0)
        .unwrap_or((0.0, source_duration));
    let relative = (position - range_start).clamp(0.0, duration);
    let audio = ready && !clip.audio_labels.is_empty();
    let seek = viewer_scrubber(kit, relative, duration, range_start, ready);
    let time = format!("{} / {}", duration_label(relative.floor()), duration_label(duration));
    let volume = if s.preview_muted { 0 } else { s.viewer_volume };
    let muted = s.preview_muted || s.viewer_volume == 0;
    let play = media_icon_button(
        kit,
        "viewer-play",
        if s.playing() { &ICON_PAUSE } else { &ICON_PLAY },
        if s.playing() { "Pause" } else { "Play" },
        ready,
        State::toggle_play,
    );
    let volume_control = media_icon_button(
        kit,
        "preview-mute",
        if muted { &ICON_MUTED } else { &ICON_VOLUME },
        if muted { "Unmute" } else { "Mute" },
        audio,
        State::toggle_preview_mute,
    );
    col()
        .key("viewer-player-controls")
        .w_full()
        .h(VIEWER_SCRIM)
        .justify_end()
        .px(14.0)
        .pb(8.0)
        .gap(4.0)
        .linear_gradient(
            std::f32::consts::PI,
            VIEWER_SCRIM_STOPS.map(|(at, alpha)| (at, Color::BLACK.alpha(alpha))),
        )
        .on_press(|_: &mut State| {})
        .child(seek)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(4.0)
                .child(row().grow(1.0).min_w(0.0).child(
                    text(time).font(MONO).color(Color::WHITE.alpha(0.88)).min_w(0.0).truncate(),
                ))
                .child(play)
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .justify_end()
                        .center_y()
                        .gap(2.0)
                        .child(volume_control)
                        .child(
                            Slider::new("viewer-volume", f32::from(volume) / 100.0)
                                .range(0.0..=1.0)
                                .step(0.05)
                                .label("Volume")
                                .hide_label()
                                .value_text(format!("{volume}%"))
                                .width(84.0)
                                .on_change(|s: &mut State, value, _committed| {
                                    s.set_viewer_volume((value * 100.0).round() as u8)
                                })
                                .build(kit),
                        )
                        .child(fullscreen_button(kit, s)),
                ),
        )
}

// ------------------------------------------------------------------ first-run setup

fn onboarding(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    step: OnboardingStep,
    _cx: &Cx<State>,
    overlays: &mut Vec<El>,
) -> El {
    let body = match step {
        OnboardingStep::Welcome => onboarding_welcome(t),
        OnboardingStep::Setup => onboarding_setup(t, kit, s, overlays),
        OnboardingStep::Try => onboarding_try(t, kit, s),
        OnboardingStep::Done => onboarding_done(t, s),
    };
    let indicator = row().w_full().gap(6.0).children(OnboardingStep::ALL.into_iter().map(|item| {
        let active = item == step;
        let passed = item.index() < step.index();
        let fill = if active {
            tok::accent(0, true)
        } else if passed {
            tok::accent(0, true).alpha(0.45)
        } else {
            t.separator
        };
        col()
            .grow(1.0)
            .gap(5.0)
            .child(el().h(3.0).w_full().radius(2.0).fill(fill).a11y_hidden())
            .child(text(item.label()).font(CAPTION).color(if active {
                t.text
            } else {
                t.text_secondary
            }))
    }));
    let skip = Button::new("Skip setup")
        .variant(ButtonVariant::Ghost)
        .on_press(State::skip_onboarding)
        .build(kit)
        .key("onboarding-skip");
    let header = row()
        .w_full()
        .justify_between()
        .center_y()
        .child(text("First-run setup").font(CAPTION).color(t.text_secondary))
        .child(skip);
    let card = col()
        .key("onboarding-card")
        .w_full()
        .padding(26.0)
        .gap(16.0)
        .fill(t.card)
        .radius(kit.radius.lg)
        .border(1.0, t.card_border)
        .child(text(step.title()).font(DISPLAY).color(t.text).wrap())
        .child(text(onboarding_subtitle(step)).font(SUBTITLE).color(t.text_secondary).wrap())
        .child(body)
        .child(el().h(1.0).w_full().fill(t.separator).a11y_hidden())
        .child(onboarding_footer(kit, step));
    let content = col().w_full().gap(12.0).child(header).child(indicator).child(card);
    col().key("onboarding").w_full().h_full().padding(28.0).child(
        row().w_full().grow(1.0).min_h(0.0).justify_center().child(
            col()
                .w_full()
                .max_w(880.0)
                .h_full()
                .min_h(0.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .scroll_edge_fade(14.0)
                .child(content),
        ),
    )
}

fn onboarding_subtitle(step: OnboardingStep) -> &'static str {
    match step {
        OnboardingStep::Welcome => {
            "A quiet replay buffer for the moments worth keeping, without an account or a cloud."
        }
        OnboardingStep::Setup => {
            "Pick where the picture and sound come from. You can change all of it later in Settings."
        }
        OnboardingStep::Try => {
            "This step only explains the save; it does not start a recording or play any audio."
        }
        OnboardingStep::Done => {
            "Your settings are ready. Laqtah stays available from the tray after the window closes."
        }
    }
}

fn onboarding_welcome(t: &tok::Theme) -> El {
    let mut body = col().key("onboarding-welcome").w_full().gap(12.0).child(
        text(
            "Laqtah keeps the last few minutes of your game in memory. When something happens, \
             save it once and keep editing afterwards.",
        )
        .font(type_::BODY)
        .color(t.text_secondary)
        .wrap(),
    );
    for (title, detail) in [
        (
            "Saves quietly",
            "No file is written until you press the save key; the replay stays in memory.",
        ),
        (
            "Local by default",
            "Clips land in your own library. There is no account, upload or telemetry.",
        ),
        ("Ready to change", "Capture, audio and every save key stay editable in Settings."),
    ] {
        body = body.child(
            row()
                .w_full()
                .items_start()
                .gap(10.0)
                .child(
                    el().size(7.0, 7.0)
                        .mt(6.0)
                        .radius(3.5)
                        .fill(tok::accent(0, true))
                        .a11y_hidden(),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(text(title).font(type_::LABEL).color(t.text))
                        .child(text(detail).font(type_::BODY).color(t.text_secondary).wrap()),
                ),
        );
    }
    body
}

fn onboarding_setup(t: &tok::Theme, kit: &Kit, s: &State, overlays: &mut Vec<El>) -> El {
    let mut body = col().key("onboarding-setup").w_full().gap(12.0);
    let (Some(defaults), Some(caps)) = (&s.defaults, &s.capabilities) else {
        let message = if s.connection == Connection::Offline {
            "Connect to the recorder to choose capture and audio sources."
        } else {
            s.defaults_error.as_deref().unwrap_or("Loading capture options…")
        };
        return body.child(settings_message(message, t.text_secondary));
    };
    let capture = &defaults.capture;
    let targets = caps
        .capture_targets
        .iter()
        .map(|target| {
            let duplicate = caps
                .capture_targets
                .iter()
                .any(|other| other.id != target.id && other.label == target.label);
            let label = if duplicate {
                format!("{} ({})", target.label, target.id)
            } else {
                target.label.clone()
            };
            (label, RecordingChange::Target(target.id.clone()))
        })
        .collect();
    body = body.child(settings_group(
        t,
        "Capture",
        [
            settings_row(
                t,
                "Capture target",
                recording_select(
                    kit,
                    s,
                    ("onboarding-target", "Capture target", SelectAppearance::Field),
                    targets,
                    RecordingChange::Target(capture.target_id.clone()),
                    if capture.target_id.is_empty() {
                        "Choose a target".into()
                    } else {
                        capture.target_id.clone()
                    },
                    overlays,
                ),
            ),
            settings_message(
                "Choose a display for your whole screen, or the desktop picker to select a game \
                 window when recording starts.",
                t.text_secondary,
            ),
        ],
    ));
    body = body.child(audio_settings(t, kit, s, caps, capture, overlays));
    body = body.child(settings_group(
        t,
        "Save key",
        [
            settings_row(t, "Global save key", primary_save_key_button(kit, s)),
            settings_message(
                "The primary key saves the full replay buffer. Click the field and press the \
                 combination you want; the desktop registers it.",
                t.text_secondary,
            ),
        ],
    ));
    body
}

fn onboarding_try(t: &tok::Theme, kit: &Kit, s: &State) -> El {
    let ready = s.onboarding_buffer_ready();
    let running = s.running();
    let session = s.capture_mode().is_session();
    let available = s.available_seconds();
    let total = s.buffer_seconds();
    let mut body = col().key("onboarding-try").w_full().gap(12.0).child(
        text(
            "Press your save key while you play, or use Save in the Recording menu above. The \
             clip appears in the library as soon as the recorder confirms it.",
        )
        .font(type_::BODY)
        .color(t.text_secondary)
        .wrap(),
    );
    let primary = s.displayed_shortcuts().into_iter().find(|shortcut| shortcut.is_primary());
    if let Some(primary) = primary {
        let keys = primary
            .trigger
            .parse::<rune::Shortcut>()
            .map_or_else(|_| vec![primary.trigger.clone()], |shortcut| shortcut.keycaps());
        if !keys.is_empty() {
            body = body.child(
                row()
                    .gap(10.0)
                    .center_y()
                    .child(text("Your save key").font(type_::LABEL).color(t.text))
                    .child(Keybind::new(&keys).build(kit).key("onboarding-save-key")),
            );
        }
    }

    let (badge, variant, message) = if ready {
        (
            "Ready",
            BadgeVariant::Success,
            format!(
                "The buffer holds {} of {} of history. Save a test clip now, or continue and \
                 save from inside a game.",
                duration_label(f64::from(available)),
                duration_label(f64::from(total))
            ),
        )
    } else if session {
        (
            "No replay buffer",
            BadgeVariant::Warning,
            "Full session mode writes one file continuously and has no replay to save. Switch to \
             Replay buffer in Settings → Recording to use the save key."
                .to_owned(),
        )
    } else if s.status() == CaptureStatus::Failed {
        (
            "Failed",
            BadgeVariant::Danger,
            "The recorder stopped with an error. Fix it from the Recording menu above, then come \
             back to this step."
                .to_owned(),
        )
    } else if s.status() == CaptureStatus::Saving {
        (
            "Saving",
            BadgeVariant::Subtle,
            "The recorder is finishing the test clip. The library updates as soon as it confirms \
             the save."
                .to_owned(),
        )
    } else if running {
        (
            "Filling",
            BadgeVariant::Subtle,
            "The replay buffer is warming up. Waiting for the first seconds of history; this \
             screen updates by itself."
                .to_owned(),
        )
    } else {
        (
            "Not running",
            BadgeVariant::Warning,
            "The replay buffer is not running yet. Start it from the Recording menu above; this \
             screen updates as soon as it holds a few seconds."
                .to_owned(),
        )
    };
    let mut buffer = col()
        .key(if ready { "onboarding-buffer-ready" } else { "onboarding-buffer-wait" })
        .w_full()
        .padding(16.0)
        .gap(10.0)
        .fill(t.bg)
        .radius(kit.radius.md)
        .border(1.0, t.card_border)
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .child(text("Replay buffer").font(type_::LABEL).color(t.text))
                .child(Badge::new(badge).variant(variant).build(kit)),
        )
        .child(
            Progress::new(Some(s.buffer_fraction())).build(kit).key("onboarding-buffer-progress"),
        )
        .child(text(message).font(type_::BODY).color(t.text_secondary).wrap());
    if ready {
        let label = if s.pending == Some(Pending::Save) { "Saving…" } else { "Save a test clip" };
        buffer = buffer.child(
            row().w_full().justify_end().child(
                Button::new(label)
                    .variant(ButtonVariant::Submit)
                    .disabled(!s.can_save())
                    .on_press(State::onboarding_test_save)
                    .build(kit)
                    .key("onboarding-test-save"),
            ),
        );
    }
    body = body.child(buffer);
    if let Some(notice) = &s.notice {
        body = body.child(notice_bar(kit, notice));
    }
    body
}

fn onboarding_done(t: &tok::Theme, s: &State) -> El {
    let mut rows = Vec::new();
    if let Some(defaults) = &s.defaults {
        let target = s.capabilities.as_ref().and_then(|caps| {
            caps.capture_targets
                .iter()
                .find(|target| target.id == defaults.capture.target_id)
                .map(|target| target.label.clone())
        });
        rows.push(settings_value(
            t,
            "Capture target",
            target.unwrap_or_else(|| {
                if defaults.capture.target_id.is_empty() {
                    "Not selected".into()
                } else {
                    defaults.capture.target_id.clone()
                }
            }),
        ));
        rows.push(settings_value(
            t,
            "Audio sources",
            match defaults.capture.audio_source_ids.len() {
                0 => "None selected".into(),
                1 => "1 source".into(),
                count => format!("{count} sources"),
            },
        ));
    }
    let key = s
        .displayed_shortcuts()
        .into_iter()
        .find(|shortcut| shortcut.is_primary())
        .map(|shortcut| shortcut.trigger)
        .unwrap_or_else(|| "Not registered".into());
    rows.push(settings_value(t, "Save key", key));
    col()
        .key("onboarding-done")
        .w_full()
        .gap(12.0)
        .child(
            text(
                "You can start the replay buffer from the Recording menu above. Everything here, \
                 including this walkthrough, stays available in Settings.",
            )
            .font(type_::BODY)
            .color(t.text_secondary)
            .wrap(),
        )
        .child(settings_group(t, "Your setup", rows))
}

fn onboarding_footer(kit: &Kit, step: OnboardingStep) -> El {
    let mut actions = row().w_full().justify_end().gap(8.0).center_y();
    if step.previous().is_some() {
        actions = actions.child(
            Button::new("Back")
                .variant(ButtonVariant::Ghost)
                .on_press(State::back_onboarding)
                .build(kit)
                .key("onboarding-back"),
        );
    }
    let label = match step {
        OnboardingStep::Welcome => "Get started",
        OnboardingStep::Done => "Open the library",
        OnboardingStep::Setup | OnboardingStep::Try => "Continue",
    };
    actions.child(
        Button::new(label)
            .variant(ButtonVariant::Submit)
            .on_press(State::advance_onboarding)
            .build(kit)
            .key("onboarding-next"),
    )
}

fn settings_group(t: &tok::Theme, title: &str, rows: impl IntoIterator<Item = El>) -> El {
    let mut card =
        col().padding(4.0).fill(t.card).radius(tok::radius::LG).border(1.0, t.card_border);
    for (index, setting) in rows.into_iter().enumerate() {
        if index > 0 {
            card = card.child(el().h(1.0).mx(12.0).fill(t.separator).a11y_hidden());
        }
        card = card.child(setting);
    }
    settings_group_card(t, title, card)
}

fn settings_group_card(t: &tok::Theme, title: &str, card: El) -> El {
    col()
        .gap(6.0)
        .child(text(title).font(type_::SECTION).color(t.text_secondary).px(12.0))
        .child(card)
}

fn settings_row(t: &tok::Theme, label: &str, control: El) -> El {
    row()
        .w_full()
        .min_h(44.0)
        .px(12.0)
        .py(6.0)
        .gap(12.0)
        .center_y()
        .child(text(label).font(type_::BODY).color(t.text).grow(1.0).min_w(0.0).wrap())
        .child(control)
}

fn settings_value(t: &tok::Theme, label: &str, value: impl rune::IntoTextStr) -> El {
    settings_row(t, label, text(value).font(type_::BODY).color(t.text_secondary).wrap())
}

fn settings_message(message: &str, color: Color) -> El {
    text(message).font(type_::BODY).color(color).wrap().padding(12.0)
}

/// The Replay buffer / Full session choice at the top of Settings -> Recording.
fn recording_mode_picker(kit: &Kit, s: &State, mode: CaptureMode, session_supported: bool) -> El {
    let selected = CaptureMode::ALL.iter().position(|choice| *choice == mode).unwrap_or(0);
    let mut control = SegmentedControl::new(&["Replay buffer", "Full session"], Some(selected))
        .label("Recording mode")
        .fit()
        .on_pick(|s: &mut State, index, _| {
            let Some(mode) = CaptureMode::ALL.get(index).copied() else {
                return;
            };
            if s.defaults.as_ref().is_some_and(|defaults| defaults.capture.mode == mode) {
                return;
            }
            if mode.is_session()
                && s.capabilities.as_ref().is_some_and(|caps| !caps.supports_session_recording)
            {
                return;
            }
            s.change_recording(RecordingChange::CaptureMode(mode));
        });
    if !s.can_change_capture() {
        control = control.aria_disabled(true);
    }
    if !session_supported {
        control = control.segment_aria_disabled(CaptureMode::ALL.len() - 1, true);
    }
    control.build(kit).key("settings-recording-mode")
}

fn recording_settings(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    overlays: &mut Vec<El>,
    wide: bool,
) -> El {
    let (Some(defaults), Some(caps)) = (&s.defaults, &s.capabilities) else {
        let message = if s.connection == Connection::Offline {
            "Connect to the recorder to change recording settings."
        } else {
            s.defaults_error.as_deref().unwrap_or("Loading recording options…")
        };
        return settings_group(t, "Recording", [settings_message(message, t.text_secondary)]);
    };
    let capture = &defaults.capture;
    let session = capture.mode.is_session();
    let session_supported = caps.supports_session_recording;
    let running = s.running();
    let subtitle = if running {
        s.capture.as_ref().and_then(|capture| capture.settings.as_ref()).map_or_else(
            || "Stop recording to change capture settings".to_string(),
            |active| {
                if active.mode.is_session() {
                    "Full session · Stop recording to change capture settings".to_string()
                } else {
                    format!(
                        "Replay buffer · {} · Stop recording to change capture settings",
                        active.replay_storage.label()
                    )
                }
            },
        )
    } else if session {
        "Full session".to_string()
    } else {
        "Replay buffer".to_string()
    };
    let header = row()
        .w_full()
        .items_start()
        .gap(12.0)
        .child(
            col()
                .grow(1.0)
                .gap(3.0)
                .min_w(0.0)
                .child(text("Recording").font(HEADING).color(t.text))
                .child(text(subtitle).font(SETTINGS_HINT).color(t.text_secondary).wrap()),
        )
        .child(recording_mode_picker(kit, s, capture.mode, session_supported));

    let [resolution, fps] = quality_selects(
        kit,
        s,
        (["resolution", "fps"], SelectAppearance::Field),
        capture.quality,
        overlays,
    );
    let preset =
        quality_preset_select(kit, s, "quality-preset", capture, SelectAppearance::Field, overlays);
    let capture_group = settings_group(
        t,
        "Capture",
        [
            settings_row(t, "Quality preset", preset),
            settings_row(t, "Resolution", resolution),
            settings_row(t, "Frame rate", fps),
        ],
    )
    .key("settings-recording-capture")
    .grow(1.0)
    .min_w(0.0);

    let auto = defaults.auto_record;
    let label = "Record detected games automatically";
    let auto_row = settings_row(
        t,
        label,
        Switch::new(auto)
            .standard()
            .label(label)
            .hide_label()
            .disabled(s.connection != Connection::Ready || s.settings_saving)
            .on_toggle(move |s: &mut State| s.change_recording(RecordingChange::AutoRecord(!auto)))
            .build(kit)
            .key("settings-auto-record"),
    );
    let mut replay_rows = Vec::new();
    if session {
        replay_rows.push(settings_value(
            t,
            "Replay storage",
            "Disk (full session files are written continuously)",
        ));
    } else {
        let durations = replay_options(caps);
        replay_rows.push(settings_row(
            t,
            "Replay length",
            recording_select(
                kit,
                s,
                ("replay", "Replay length", SelectAppearance::Field),
                durations,
                RecordingChange::ReplaySeconds(capture.replay_seconds),
                duration_label(f64::from(capture.replay_seconds)),
                overlays,
            ),
        ));
        let disk_supported =
            caps.memory.as_ref().map_or(!cfg!(windows), |memory| memory.disk_replay_supported);
        let storage_options = ReplayStorage::ALL
            .into_iter()
            .filter(|storage| *storage != ReplayStorage::Disk || disk_supported)
            .map(|storage| (storage.label().to_string(), RecordingChange::ReplayStorage(storage)))
            .collect();
        replay_rows.push(settings_row(
            t,
            "Replay storage",
            recording_select(
                kit,
                s,
                ("replay-storage", "Replay storage", SelectAppearance::Field),
                storage_options,
                RecordingChange::ReplayStorage(capture.replay_storage),
                capture.replay_storage.label().to_string(),
                overlays,
            ),
        ));
        if !disk_supported {
            replay_rows.push(settings_message(
                "This capture engine has no Disk replay support; the ring stays in RAM.",
                t.text_secondary,
            ));
        }
    }
    replay_rows.push(auto_row);
    let replay_group =
        settings_group(t, if session { "Full session" } else { "Replay buffer" }, replay_rows)
            .key("settings-recording-replay")
            .grow(1.0)
            .min_w(0.0);

    let columns = if wide {
        row().w_full().gap(14.0).items_start().child(capture_group).child(replay_group)
    } else {
        col().w_full().gap(14.0).child(capture_group).child(replay_group)
    };

    let codec = codec_select(kit, s, "codec", SelectAppearance::Field, capture.codec, overlays);
    let encoder =
        encoder_select(kit, s, "encoder", SelectAppearance::Field, capture.encoder, overlays);
    let bitrate = bitrate_select(
        kit,
        s,
        "bitrate",
        SelectAppearance::Field,
        capture.video_bitrate_kbps,
        overlays,
    );
    let encoding = if wide {
        let field = |label: &'static str, control: El| {
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .padding(10.0)
                .child(text(label).font(CAPTION).color(t.text_secondary))
                .child(control)
        };
        let card = row()
            .w_full()
            .gap(4.0)
            .padding(4.0)
            .fill(t.card)
            .radius(tok::radius::LG)
            .border(1.0, t.card_border)
            .child(field("Codec", codec))
            .child(field("Encoder", encoder))
            .child(field("Video bitrate", bitrate));
        settings_group_card(t, "Encoding", card)
    } else {
        settings_group(
            t,
            "Encoding",
            [
                settings_row(t, "Codec", codec),
                settings_row(t, "Encoder", encoder),
                settings_row(t, "Video bitrate", bitrate),
            ],
        )
    }
    .key("settings-recording-encoding");

    let mut page = col().key("settings-recording-page").w_full().gap(14.0).child(header);
    if !session_supported {
        page = page.child(
            text("Full session recording is not available with this capture engine yet.")
                .font(SETTINGS_HINT)
                .color(t.text_secondary)
                .wrap()
                .px(2.0),
        );
    }
    page = page.child(columns).child(encoding);
    if session {
        page = page.child(session_disk_note(t, capture, caps.memory.as_ref()));
    } else {
        let memory_card = replay_memory_card(t, kit, capture, caps.memory.as_ref())
            .key("settings-recording-budget");
        page = page.child(settings_group_card(t, "Replay memory", memory_card));
    }
    page
}

/// The replay budget line in Settings → Recording. It uses the contract's pure storage policy,
/// so the numbers next to the replay length are exactly the ones that decide whether a session
/// can start. Machine figures are omitted when capabilities carry no memory report.
pub(crate) fn buffer_budget_copy(
    capture: &laqtah_contract::CaptureSettings,
    memory: Option<&MemoryInfo>,
) -> String {
    let payload = capture.estimated_payload_megabytes();
    let guarded = capture.estimated_guarded_megabytes();
    let tracks = capture.audio_track_count();
    let description = format!(
        "{} Mbps video + {} kbps × {} audio track{}",
        capture.video_bitrate_kbps / 1000,
        capture.audio_bitrate_kbps,
        tracks,
        if tracks == 1 { "" } else { "s" },
    );
    let mut copy = format!(
        "Estimated replay RAM ~{guarded:.0} MB for a {} replay ({payload:.0} MB encoded; {description}).",
        duration_label(f64::from(capture.replay_seconds)),
    );
    let Some(memory) = memory else {
        copy.push_str(
            " Connect to the recorder to see this machine's RAM budget and disk requirement.",
        );
        return copy;
    };
    let policy = capture.replay_policy(memory);
    copy.push_str(&format!(
        " This machine's RAM budget is {:.0} MB ({:.0} MB total, {:.0}% of it) with {:.0} MB free; at least {:.0} MB must stay free.",
        policy.ram_budget_mb,
        memory.total_mb as f64,
        laqtah_contract::ReplayPolicy::RAM_BUDGET_FRACTION * 100.0,
        policy.available_ram_mb,
        laqtah_contract::ReplayPolicy::RAM_FREE_RESERVE_MB,
    ));
    let resolution = policy.resolve(capture.replay_storage);
    match &resolution {
        Ok(ReplayStorage::Ram) => copy.push_str(&format!(
            " {}: about {} fit at this bitrate and track count.",
            if capture.replay_storage == ReplayStorage::Auto {
                "Auto will use RAM"
            } else {
                "RAM replay fits"
            },
            duration_label(f64::from(capture.max_ram_replay_seconds(memory))),
        )),
        Ok(ReplayStorage::Disk) => copy.push_str(&format!(
            " {}: it needs about {:.0} MB free in the library folder, where {} MB is free.",
            if capture.replay_storage == ReplayStorage::Auto {
                "Auto will keep the ring on disk"
            } else {
                "Disk replay fits"
            },
            policy.disk_need_mb,
            memory.disk_free_mb,
        )),
        Ok(ReplayStorage::Auto) => {}
        Err(reason) => copy.push_str(&format!(" {reason}")),
    }
    if !matches!(resolution, Ok(ReplayStorage::Disk)) {
        copy.push_str(&format!(
            " Disk replay needs about {:.0} MB free in the library folder, where {} MB is free{}.",
            policy.disk_need_mb,
            memory.disk_free_mb,
            if memory.disk_replay_supported { "" } else { " (unsupported by this engine)" },
        ));
    }
    copy
}

fn memory_size_label(megabytes: f64) -> String {
    if megabytes >= 1024.0 {
        format!("{:.1} GB", megabytes / 1024.0)
    } else {
        format!("{megabytes:.0} MB")
    }
}

fn replay_memory_card(
    t: &tok::Theme,
    kit: &Kit,
    capture: &laqtah_contract::CaptureSettings,
    memory: Option<&MemoryInfo>,
) -> El {
    let guarded = capture.estimated_guarded_megabytes();
    let Some(memory) = memory else {
        return row()
            .w_full()
            .padding(16.0)
            .gap(16.0)
            .center_y()
            .fill(t.card)
            .radius(tok::radius::LG)
            .border(1.0, t.card_border)
            .child(
                ProgressCircle::new(0.0)
                    .size(96.0)
                    .thickness(9.0)
                    .color(t.text_secondary)
                    .label("Replay memory use")
                    .build(kit),
            )
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(5.0)
                    .child(text("Estimated replay RAM").font(type_::BODY).color(t.text))
                    .child(
                        text(format!("~ {}", memory_size_label(guarded)))
                            .font(SETTINGS_MEMORY)
                            .color(t.text),
                    )
                    .child(
                        text("Connect to the recorder to see this machine's RAM budget.")
                            .font(CAPTION)
                            .color(t.text_secondary)
                            .wrap(),
                    ),
            )
            .help("Replay RAM depends on the configured length, bitrate and audio tracks.");
    };
    let policy = capture.replay_policy(memory);
    let estimated = memory_size_label(policy.guarded_mb);
    let budget = memory_size_label(policy.ram_budget_mb);
    let fraction = if policy.ram_budget_mb > 0.0 {
        (policy.guarded_mb / policy.ram_budget_mb).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let resolution = policy.resolve(capture.replay_storage);
    let storage = match (&resolution, capture.replay_storage) {
        (Ok(ReplayStorage::Ram), ReplayStorage::Auto) => "Auto selects RAM",
        (Ok(ReplayStorage::Disk), ReplayStorage::Auto) => "Auto selects Disk",
        (Ok(ReplayStorage::Ram), _) => "RAM storage",
        (Ok(ReplayStorage::Disk), _) => "Disk storage",
        _ => "Storage unavailable",
    };
    let tracks = capture.audio_track_count();
    let meta = format!(
        "{storage} · {} at {} · {} audio track{}",
        duration_label(f64::from(capture.replay_seconds)),
        bitrate_label(capture.video_bitrate_kbps),
        tracks,
        if tracks == 1 { "" } else { "s" },
    );
    let headroom = (policy.ram_budget_mb - policy.guarded_mb).max(0.0);
    let max_seconds = capture.max_ram_replay_seconds(memory);
    let stat = |label: &'static str, value: String| {
        col()
            .grow(1.0)
            .min_w(0.0)
            .gap(2.0)
            .child(text(label).font(CAPTION).color(t.text_secondary))
            .child(text(value).font(SETTINGS_STAT).color(t.text))
    };
    let ring_size = 112.0;
    let ring = el()
        .key("settings-recording-ring")
        .w(ring_size)
        .h(ring_size)
        .child(
            ProgressCircle::new(fraction)
                .size(ring_size)
                .thickness(10.0)
                .color(tok::accent(0, true))
                .label("Replay memory use")
                .value_text(format!("{estimated} of {budget}"))
                .build(kit),
        )
        .child(
            col()
                .absolute(0.0, 0.0)
                .w(ring_size)
                .h(ring_size)
                .items_center()
                .justify_center()
                .gap(1.0)
                .child(text(estimated.clone()).font(SETTINGS_MEMORY).color(t.text))
                .child(text(format!("of {budget}")).font(CAPTION).color(t.text_secondary)),
        );
    let copy = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(10.0)
        .child(text("Estimated replay RAM").font(type_::BODY).color(t.text))
        .child(
            col()
                .w_full()
                .gap(9.0)
                .child(
                    row()
                        .w_full()
                        .gap(18.0)
                        .child(stat(
                            "Replay length",
                            duration_label(f64::from(capture.replay_seconds)),
                        ))
                        .child(stat("Max at this bitrate", duration_label(f64::from(max_seconds)))),
                )
                .child(
                    row()
                        .w_full()
                        .gap(18.0)
                        .child(stat("RAM budget", budget.clone()))
                        .child(stat("Headroom", memory_size_label(headroom))),
                ),
        )
        .child(text(meta).font(CAPTION).color(t.text_secondary).wrap());
    let help = buffer_budget_copy(capture, Some(memory));
    row()
        .w_full()
        .padding(16.0)
        .gap(20.0)
        .center_y()
        .fill(t.card)
        .radius(tok::radius::LG)
        .border(1.0, t.card_border)
        .child(ring)
        .child(copy)
        .help(help)
}

/// The disk note for a full session. Unlike a replay buffer, the session length is chosen by
/// the person pressing Stop, so the bitrate estimate is a warning, not a fixed allocation.
pub(crate) fn session_disk_copy(
    capture: &laqtah_contract::CaptureSettings,
    memory: Option<&MemoryInfo>,
) -> String {
    let tracks = capture.audio_track_count();
    let mut copy = format!(
        "Full session writes one MKV file to the library folder until you stop. At {} Mbps video + {} kbps × {} audio track{} one hour is about {:.0} MB; MKV was chosen so a crash or forced stop leaves a readable file.",
        capture.video_bitrate_kbps / 1000,
        capture.audio_bitrate_kbps,
        tracks,
        if tracks == 1 { "" } else { "s" },
        capture.session_hour_megabytes(),
    );
    let Some(memory) = memory else {
        copy.push_str(
            " Connect to the recorder to see this machine's free space and the 2 GB minimum.",
        );
        return copy;
    };
    copy.push_str(&format!(
        " {} MB is free in the library folder; full session recording requires at least {} MB to start.",
        memory.disk_free_mb,
        laqtah_contract::CaptureSettings::SESSION_MIN_DISK_MB as u64,
    ));
    if capture.session_hour_megabytes() > memory.disk_free_mb as f64 {
        copy.push_str(" That free space holds less than one hour at this bitrate, so a long session can fill the disk.");
    }
    copy
}

/// A short start-time warning for the recording popover. The full explanation stays in Settings.
pub(crate) fn session_disk_warning_copy(
    capture: &laqtah_contract::CaptureSettings,
    memory: Option<&MemoryInfo>,
) -> Option<String> {
    let memory = memory?;
    if (memory.disk_free_mb as f64) < laqtah_contract::CaptureSettings::SESSION_MIN_DISK_MB {
        return Some(format!(
            "Full session recording needs at least {} MB free in the library folder; {} MB is available.",
            laqtah_contract::CaptureSettings::SESSION_MIN_DISK_MB as u64,
            memory.disk_free_mb
        ));
    }
    (capture.session_hour_megabytes() > memory.disk_free_mb as f64).then(|| {
        format!(
            "One hour at this bitrate is about {:.0} MB; only {} MB is free in the library folder, so a long session can fill the disk.",
            capture.session_hour_megabytes(),
            memory.disk_free_mb
        )
    })
}

fn session_disk_note(
    t: &tok::Theme,
    capture: &laqtah_contract::CaptureSettings,
    memory: Option<&MemoryInfo>,
) -> El {
    let warning = memory.is_some_and(|memory| {
        (memory.disk_free_mb as f64) < laqtah_contract::CaptureSettings::SESSION_MIN_DISK_MB
            || capture.session_hour_megabytes() > memory.disk_free_mb as f64
    });
    col()
        .key("settings-session-disk")
        .w_full()
        .gap(4.0)
        .padding(16.0)
        .fill(t.card)
        .radius(tok::radius::LG)
        .border(1.0, t.card_border)
        .child(text("Full session disk use").font(type_::BODY).color(t.text).wrap())
        .child(
            text(session_disk_copy(capture, memory))
                .font(CAPTION)
                .color(if warning { tok::accent(3, true) } else { t.text_secondary })
                .wrap(),
        )
}

fn settings_audio_section(t: &tok::Theme, kit: &Kit, s: &State, overlays: &mut Vec<El>) -> El {
    match (&s.defaults, &s.capabilities) {
        (Some(defaults), Some(caps)) => {
            audio_settings(t, kit, s, caps, &defaults.capture, overlays)
        }
        _ => {
            let message = if s.connection == Connection::Offline {
                "Connect to the recorder to change audio settings."
            } else {
                s.defaults_error.as_deref().unwrap_or("Loading audio options…")
            };
            settings_group(t, "Audio", [settings_message(message, t.text_secondary)])
        }
    }
}

fn resolution_label(quality: Quality) -> String {
    let standard = matches!(quality.height, 360 | 480 | 720 | 1080 | 1440 | 2160);
    if standard || u64::from(quality.width) * 9 == u64::from(quality.height) * 16 {
        format!("{}p", quality.height)
    } else {
        format!("{} × {}", quality.width, quality.height)
    }
}

/// The longer display name used inside the resolution menu.
fn resolution_name(quality: Quality) -> String {
    match quality.height {
        360 => "Low (360p)".to_string(),
        480 => "Medium (480p)".to_string(),
        720 => "High (720p)".to_string(),
        1080 => "Full HD (1080p)".to_string(),
        1440 => "QHD 2K (1440p)".to_string(),
        2160 => "UHD 4K (2160p)".to_string(),
        _ => resolution_label(quality),
    }
}

fn fps_label(quality: Quality) -> String {
    format!("{} FPS", quality.fps)
}

/// The named preset rows the quality menus offer. A preset always changes resolution, frame
/// rate and bitrate together. Matching is derived from the three values, so any manual edit
/// naturally shows as Custom without storing a separate "preset" flag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct QualityPreset {
    label: &'static str,
    quality: Quality,
    bitrate_kbps: u32,
}

const QUALITY_PRESETS: [QualityPreset; 6] = [
    QualityPreset {
        label: "Low (360p30, 3 Mbps)",
        quality: Quality { width: 640, height: 360, fps: 30 },
        bitrate_kbps: 3_000,
    },
    QualityPreset {
        label: "Standard (720p30, 7 Mbps)",
        quality: Quality { width: 1280, height: 720, fps: 30 },
        bitrate_kbps: 7_000,
    },
    QualityPreset {
        label: "High (1080p30, 15 Mbps)",
        quality: Quality { width: 1920, height: 1080, fps: 30 },
        bitrate_kbps: 15_000,
    },
    QualityPreset {
        label: "Smooth (1080p60, 20 Mbps)",
        quality: Quality { width: 1920, height: 1080, fps: 60 },
        bitrate_kbps: 20_000,
    },
    QualityPreset {
        label: "QHD (1440p60, 25 Mbps)",
        quality: Quality { width: 2560, height: 1440, fps: 60 },
        bitrate_kbps: 25_000,
    },
    QualityPreset {
        label: "4K (2160p30, 50 Mbps)",
        quality: Quality { width: 3840, height: 2160, fps: 30 },
        bitrate_kbps: 50_000,
    },
];

pub(crate) const CUSTOM_PRESET_LABEL: &str = "Custom";

fn matching_quality_preset(capture: &laqtah_contract::CaptureSettings) -> Option<QualityPreset> {
    QUALITY_PRESETS.into_iter().find(|preset| {
        preset.quality == capture.quality && preset.bitrate_kbps == capture.video_bitrate_kbps
    })
}

/// The preset name shown by the quality menus, or `Custom` after a manual change.
pub(crate) fn quality_preset_label(capture: &laqtah_contract::CaptureSettings) -> &'static str {
    matching_quality_preset(capture).map_or(CUSTOM_PRESET_LABEL, |preset| preset.label)
}

fn quality_preset_select(
    kit: &Kit,
    s: &State,
    key: &'static str,
    capture: &laqtah_contract::CaptureSettings,
    appearance: SelectAppearance,
    overlays: &mut Vec<El>,
) -> El {
    let supported = s.capabilities.as_ref().map(|caps| caps.qualities.as_slice());
    let mut options: Vec<(String, RecordingChange)> = QUALITY_PRESETS
        .into_iter()
        .filter(|preset| supported.is_none_or(|qualities| qualities.contains(&preset.quality)))
        .map(|preset| {
            (
                preset.label.to_string(),
                RecordingChange::QualityPreset {
                    quality: preset.quality,
                    bitrate_kbps: preset.bitrate_kbps,
                },
            )
        })
        .collect();
    // The Custom row keeps the select responsive but changes nothing: the user edits the
    // resolution, frame rate or bitrate rows below.
    options.push((
        CUSTOM_PRESET_LABEL.to_string(),
        RecordingChange::QualityPreset {
            quality: capture.quality,
            bitrate_kbps: capture.video_bitrate_kbps,
        },
    ));
    recording_select(
        kit,
        s,
        (key, "Quality preset", appearance),
        options,
        RecordingChange::QualityPreset {
            quality: capture.quality,
            bitrate_kbps: capture.video_bitrate_kbps,
        },
        quality_preset_label(capture).to_string(),
        overlays,
    )
}

fn quality_selects(
    kit: &Kit,
    s: &State,
    ([resolution_key, fps_key], appearance): ([&'static str; 2], SelectAppearance),
    current: Quality,
    overlays: &mut Vec<El>,
) -> [El; 2] {
    let mut resolutions =
        s.capabilities.as_ref().map_or_else(Vec::new, |caps| caps.qualities.clone());
    let mut rates: Vec<_> = resolutions
        .iter()
        .copied()
        .filter(|quality| (quality.width, quality.height) == (current.width, current.height))
        .collect();
    rates.sort_by_key(|quality| quality.fps);
    rates.dedup_by_key(|quality| quality.fps);
    // Choose the nearest supported frame rate if a resolution lacks the current one.
    resolutions
        .sort_by_key(|quality| (quality.height, quality.width, quality.fps.abs_diff(current.fps)));
    resolutions.dedup_by_key(|quality| (quality.width, quality.height));
    [
        recording_select(
            kit,
            s,
            (resolution_key, "Resolution", appearance),
            resolutions
                .into_iter()
                .map(|quality| (resolution_name(quality), RecordingChange::Quality(quality)))
                .collect(),
            RecordingChange::Quality(current),
            resolution_name(current),
            overlays,
        ),
        recording_select(
            kit,
            s,
            (fps_key, "Frame rate", appearance),
            rates
                .into_iter()
                .map(|quality| (fps_label(quality), RecordingChange::Quality(quality)))
                .collect(),
            RecordingChange::Quality(current),
            fps_label(current),
            overlays,
        ),
    ]
}

fn replay_options(caps: &laqtah_contract::Capabilities) -> Vec<(String, RecordingChange)> {
    caps.replay_seconds_options
        .iter()
        .map(|&seconds| {
            (duration_label(f64::from(seconds)), RecordingChange::ReplaySeconds(seconds))
        })
        .collect()
}

/// Codecs the connected engine can encode. An empty or missing capability list means the
/// backend did not report one; offer every codec and let the engine validate at start.
fn supported_codecs(s: &State) -> Vec<VideoCodec> {
    s.capabilities
        .as_ref()
        .map(|caps| caps.video_codecs.clone())
        .filter(|codecs| !codecs.is_empty())
        .unwrap_or_else(|| VideoCodec::ALL.to_vec())
}

fn codec_select(
    kit: &Kit,
    s: &State,
    key: &'static str,
    appearance: SelectAppearance,
    current: VideoCodec,
    overlays: &mut Vec<El>,
) -> El {
    recording_select(
        kit,
        s,
        (key, "Codec", appearance),
        supported_codecs(s)
            .into_iter()
            .map(|codec| (codec.label().to_string(), RecordingChange::Codec(codec)))
            .collect(),
        RecordingChange::Codec(current),
        current.label().to_string(),
        overlays,
    )
}

fn encoder_select(
    kit: &Kit,
    s: &State,
    key: &'static str,
    appearance: SelectAppearance,
    current: VideoEncoder,
    overlays: &mut Vec<El>,
) -> El {
    recording_select(
        kit,
        s,
        (key, "Encoder", appearance),
        VideoEncoder::ALL
            .into_iter()
            .map(|encoder| (encoder.label().to_string(), RecordingChange::Encoder(encoder)))
            .collect(),
        RecordingChange::Encoder(current),
        current.label().to_string(),
        overlays,
    )
}

fn bitrate_select(
    kit: &Kit,
    s: &State,
    key: &'static str,
    appearance: SelectAppearance,
    current: u32,
    overlays: &mut Vec<El>,
) -> El {
    let mut options =
        s.capabilities.as_ref().map(|caps| caps.video_bitrate_options.clone()).unwrap_or_default();
    if options.is_empty() {
        options =
            vec![3_000, 5_000, 7_000, 10_000, 15_000, 20_000, 25_000, 30_000, 50_000, 100_000];
    }
    recording_select(
        kit,
        s,
        (key, "Video bitrate", appearance),
        options
            .into_iter()
            .map(|kbps| (bitrate_label(kbps), RecordingChange::VideoBitrate(kbps)))
            .collect(),
        RecordingChange::VideoBitrate(current),
        bitrate_label(current),
        overlays,
    )
}

fn bitrate_label(kbps: u32) -> String {
    if kbps.is_multiple_of(1000) { format!("{} Mbps", kbps / 1000) } else { format!("{kbps} kbps") }
}

fn recording_select(
    kit: &Kit,
    s: &State,
    (key, label, appearance): (&'static str, &'static str, SelectAppearance),
    options: Vec<(String, RecordingChange)>,
    current: RecordingChange,
    fallback: String,
    overlays: &mut Vec<El>,
) -> El {
    let labels: Vec<&str> = options.iter().map(|(label, _)| label.as_str()).collect();
    let selected =
        options.iter().find(|(_, value)| *value == current).map(|(label, _)| label.as_str());
    let select = Select::new(format!("settings-{key}"), &labels)
        .appearance(appearance)
        .width(218.0)
        .label(label)
        .current(selected)
        .placeholder(fallback)
        .disabled(!s.can_change_capture() || options.is_empty())
        .open(s.settings_menu.as_deref() == Some(key))
        .on_toggle(move |s: &mut State| {
            s.settings_menu = (s.settings_menu.as_deref() != Some(key)).then(|| key.to_string());
        })
        .on_close(|s: &mut State| s.settings_menu = None);
    select
        .on_choose(move |s: &mut State, choice, _| {
            s.settings_menu = None;
            if let Some((_, value)) = options.iter().find(|(label, _)| label == choice)
                && *value != current
            {
                s.change_recording(value.clone());
            }
        })
        .build(kit, overlays)
}

fn audio_settings(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    caps: &laqtah_contract::Capabilities,
    capture: &laqtah_contract::CaptureSettings,
    overlays: &mut Vec<El>,
) -> El {
    crate::audio_design::audio_settings(
        t,
        kit,
        caps,
        capture,
        &s.remembered_audio_apps,
        s.audio_mode,
        s.audio_sources_expanded,
        s.settings_menu.as_deref() == Some("settings-audio-bitrate"),
        s.settings_menu.as_deref() == Some("settings-audio-microphone"),
        s.mic_level,
        s.mic_level_reason.as_deref(),
        s.connection != Connection::Ready || s.settings_saving,
        s.running(),
        overlays,
    )
}

fn storage_limit_select(kit: &Kit, s: &State, overlays: &mut Vec<El>) -> El {
    const KEY: &str = "storage-limit";
    const GB: u64 = 1024 * 1024 * 1024;
    let current = s.library.as_ref().and_then(|info| info.limit_bytes);
    let mut options = vec![0, 5, 10, 25, 50, 100, 250, 500, 1000];
    if let Some(gigabytes) = current.and_then(|bytes| u32::try_from(bytes / GB).ok()) {
        options.push(gigabytes);
        options.sort_unstable();
        options.dedup();
    }
    let labels: Vec<_> = options
        .iter()
        .map(|&gb| if gb == 0 { "No limit".into() } else { format!("{gb} GB") })
        .collect();
    let selected = options
        .iter()
        .position(|&gb| current == Some(u64::from(gb) * GB))
        .map(|index| labels[index].as_str());
    Select::new(KEY, &labels)
        .appearance(SelectAppearance::Field)
        .width(218.0)
        .label("Storage limit")
        .current(selected)
        .placeholder(storage_limit_label(current))
        .disabled(s.connection != Connection::Ready || s.library.is_none() || s.settings_saving)
        .open(s.settings_menu.as_deref() == Some(KEY))
        .on_toggle(|s: &mut State| {
            s.settings_menu = (s.settings_menu.as_deref() != Some(KEY)).then(|| KEY.to_string());
        })
        .on_close(|s: &mut State| s.settings_menu = None)
        .on_choose(move |s: &mut State, label, _| {
            s.settings_menu = None;
            if let Some(index) = labels.iter().position(|option| option == label) {
                let gb = options[index];
                if current != Some(u64::from(gb) * GB) {
                    s.set_storage_limit(gb);
                }
            }
        })
        .build(kit, overlays)
}

fn trash_retention_label(days: u32) -> String {
    match days {
        0 => "Never".into(),
        1 => "1 day".into(),
        _ => format!("{days} days"),
    }
}

fn trash_retention_select(kit: &Kit, s: &State, overlays: &mut Vec<El>) -> El {
    const KEY: &str = "trash-retention";
    const CHOICES: [u32; 7] = [0, 1, 3, 7, 14, 30, 90];
    let current = s.library.as_ref().map(|info| info.trash_retention_days);
    let mut options = CHOICES.to_vec();
    if let Some(days) = current {
        options.push(days);
        options.sort_unstable();
        options.dedup();
    }
    let labels: Vec<_> = options.iter().copied().map(trash_retention_label).collect();
    let selected = current
        .and_then(|days| options.iter().position(|&option| option == days))
        .map(|index| labels[index].as_str());
    Select::new(KEY, &labels)
        .appearance(SelectAppearance::Field)
        .width(218.0)
        .label("Trash retention")
        .current(selected)
        .placeholder(current.map_or_else(
            || trash_retention_label(laqtah_contract::DEFAULT_TRASH_RETENTION_DAYS),
            trash_retention_label,
        ))
        .disabled(s.connection != Connection::Ready || s.library.is_none() || s.settings_saving)
        .open(s.settings_menu.as_deref() == Some(KEY))
        .on_toggle(|s: &mut State| {
            s.settings_menu = (s.settings_menu.as_deref() != Some(KEY)).then(|| KEY.to_string());
        })
        .on_close(|s: &mut State| s.settings_menu = None)
        .on_choose(move |s: &mut State, label, _| {
            s.settings_menu = None;
            if let Some(index) = labels.iter().position(|option| option == label) {
                let days = options[index];
                if current != Some(days) {
                    s.set_trash_retention_days(days);
                }
            }
        })
        .build(kit, overlays)
}

fn settings(t: &tok::Theme, kit: &Kit, s: &State, overlays: &mut Vec<El>, wide: bool) -> El {
    use SettingsSection::*;
    use rune_theme_opencode::icons;

    let search = TextInput::new(&s.settings_search)
        .width(None)
        .label("Search settings")
        .placeholder("Search settings")
        .clear_button()
        .on_edit(|s: &mut State| &mut s.settings_search)
        .on_change(|s: &mut State, tx| {
            s.settings_menu = None;
            tx.scroll_to_y("settings-search-results", 0.0);
        })
        .build(kit)
        .key("settings-search");

    let mut sidebar = Sidebar::new()
        .label("Settings")
        .inset(10.0)
        .header(col().gap(10.0).child(text("Settings").font(HEADING).color(t.text)).child(search))
        .header_padding(10.0, 16.0)
        .row_gap(4.0);
    let query = s.settings_search.text.to_lowercase();
    let searching = !query.trim().is_empty();
    let mut results = Vec::new();
    let mut scroll_key = "settings-recording";
    let sections: &[SettingsSearchSection] = &[
        (
            Recording,
            "Recording",
            &icons::OUTLINE_VIDEO,
            "settings-recording",
            &[
                ("Recording mode", "replay buffer full session continuous"),
                ("Quality preset", "preset quality low standard high smooth qhd 4k custom"),
                ("Resolution", "quality"),
                ("Frame rate", "fps hz"),
                ("Codec", "video h264 hevc av1 vp8 vp9"),
                ("Encoder", "gpu cpu hardware software"),
                ("Replay length", "duration buffer"),
                ("Replay storage", "storage disk ram memory auto replay ring"),
                ("Estimated replay RAM", "memory budget guard ram disk"),
                ("Video bitrate", "quality mbps"),
                ("Record detected games automatically", "auto record"),
            ],
        ),
        (
            Audio,
            "Audio",
            &icons::WAVEFORM,
            "settings-audio",
            &[
                ("Audio layout", "recording mode all pc audio separate sources devices apps"),
                ("Audio sources", "recording audio application device output speaker system"),
                ("Microphone", "device input mic level test mono"),
                ("Mono input", "microphone single channel downmix"),
                ("Combined stereo mix", "separate audio tracks mix combined playback track"),
                ("Audio bitrate", "quality kbps per track"),
            ],
        ),
        (
            Library,
            "Library",
            &icons::FOLDER,
            "settings-library",
            &[
                ("Change folder", "path location"),
                ("Used and free space", "disk"),
                ("Storage limit", "disk quota"),
                ("Trash retention", "trash recycle bin purge auto delete days retention"),
            ],
        ),
        (
            Desktop,
            "Desktop",
            &icons::KEYBOARD,
            "settings-desktop",
            &[
                ("Global save key", "shortcut hotkey keybind"),
                ("Clip keys", "shortcut hotkey duration 30 60 120 add remove"),
                ("Tray", ""),
                ("Notifications", ""),
                ("Save sound", "chime tone audio feedback success failure"),
                ("Start at login", "autostart startup login background tray"),
            ],
        ),
        (
            Appearance,
            "Appearance",
            &icons::SLIDERS,
            "settings-appearance",
            &[
                ("Appearance", "system light dark mode colour scheme color scheme"),
                ("Theme", "opencode neutral palette colours colors"),
                ("Palette", "ember ocean forest colour color preset"),
                ("Motion", "system full reduced animation accessibility"),
            ],
        ),
        (
            Environment,
            "Environment",
            &icons::MONITOR,
            "settings-environment",
            &[
                ("Refresh devices", ""),
                ("Engine", "version"),
                ("First-run setup", "onboarding walkthrough setup again welcome"),
                (
                    "Updates",
                    "update release feed version check notify skip channel stable dev automatic",
                ),
                ("What's new", "release notes changelog changes"),
                ("About", "version contract engine library root build"),
            ],
        ),
    ];
    for &(section, label, icon, key, controls) in sections {
        let selected = s.settings_section == section;
        if selected {
            scroll_key = key;
        }
        let nav_row = || {
            SidebarRow::new(label)
                .icon(icon)
                .on_select(move |s: &mut State, _| s.select_settings_section(section))
        };
        sidebar = sidebar
            .child(nav_row().selected(selected && !searching).build(kit).key(format!("{key}-nav")));
        if searching {
            let matches = |keywords: &str| {
                let keywords = keywords.to_lowercase();
                query.split_whitespace().all(|term| keywords.contains(term))
            };
            let matching_controls = controls
                .iter()
                .filter(|(control, aliases)| matches(&format!("{label} {control} {aliases}")))
                .map(|(control, _)| *control)
                .collect::<Vec<_>>();
            if !matching_controls.is_empty() {
                results.push(
                    nav_row()
                        .subtitle(matching_controls.join(" · "))
                        .build(kit)
                        .key(format!("{key}-result")),
                );
            }
        }
    }

    let section = if searching {
        scroll_key = "settings-search-results";
        if results.is_empty() {
            section(t, "No matching settings")
        } else {
            col().gap(4.0).children(results)
        }
    } else {
        match s.settings_section {
            Recording => recording_settings(t, kit, s, overlays, wide),
            Audio => settings_audio_section(t, kit, s, overlays),
            Library => settings_library(t, kit, s, overlays),
            Desktop => settings_desktop(t, kit, s, overlays),
            Appearance => settings_appearance(t, kit, s),
            Environment => settings_environment(t, kit, s),
        }
    };
    let mut body = col().grow(1.0).min_w(0.0).min_h(0.0).padding(22.0).gap(12.0);
    if s.settings_saving {
        body = body.child(text("Saving…").font(CAPTION).color(t.text_secondary));
    }
    if let Some(notice) = &s.notice {
        body = body.child(notice_bar(kit, notice));
    }
    row()
        .w_full()
        .h_full()
        .child(sidebar.build(kit).w(166.0).border_sides([0.0, 1.0, 0.0, 0.0], t.card_border))
        .child(
            body.child(
                col()
                    .key(scroll_key)
                    .grow(1.0)
                    .min_h(0.0)
                    .scroll(ScrollSpec { stick_bottom: false })
                    .scroll_edge_fade(12.0)
                    .child(section),
            ),
        )
}

/// A Settings section and the words its controls answer to, for the search.
type SettingsSearchSection = (
    SettingsSection,
    &'static str,
    &'static rune::Icon,
    &'static str,
    &'static [(&'static str, &'static str)],
);

fn settings_library(t: &tok::Theme, kit: &Kit, s: &State, overlays: &mut Vec<El>) -> El {
    let folder = s.library.as_ref().map(|info| info.root.as_str()).unwrap_or("Folder unavailable");
    settings_group(
        t,
        "Library",
        [
            settings_row(
                t,
                folder,
                Button::new("Change folder…")
                    .disabled(!s.can_change_capture())
                    .on_press(State::choose_library)
                    .build(kit)
                    .key("settings-library-folder"),
            ),
            settings_value(
                t,
                "Used",
                bytes_label(s.library.as_ref().and_then(|info| info.used_bytes)),
            ),
            settings_value(
                t,
                "Free",
                bytes_label(s.library.as_ref().and_then(|info| info.free_bytes)),
            ),
            settings_row(t, "Storage limit", storage_limit_select(kit, s, overlays)),
            settings_row(t, "Trash retention", trash_retention_select(kit, s, overlays)),
            settings_message(
                "Trashed clips and drafts are permanently deleted after the retention time; Never keeps them until deleted manually. At the storage limit, new replay saves pause until you free space or raise the limit. Saved clips are kept.",
                t.text_secondary,
            ),
        ],
    )
    .key("settings-library-group")
}

fn shortcut_key_button(
    kit: &Kit,
    key: String,
    trigger: Option<&str>,
    capturing: bool,
    held: Option<rune::Mods>,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    let keys = if capturing {
        held.map_or_else(Vec::new, rune::modifier_keycaps)
    } else {
        trigger.map_or_else(Vec::new, |trigger| {
            trigger
                .parse::<rune::Shortcut>()
                .map_or_else(|_| vec![trigger.to_owned()], |shortcut| shortcut.keycaps())
        })
    };
    let field_label = if capturing { "Press shortcut" } else { "Record shortcut" };
    let accessible = format!(
        "Save replay shortcut, {}",
        if keys.is_empty() { field_label.to_owned() } else { keys.join(" ") }
    );
    let field_keycaps = (!keys.is_empty()).then(|| Keybind::new(&keys).build(kit));
    Button::new(accessible)
        .variant(ButtonVariant::Outline)
        .help("Click, then press the keys. Esc clears this binding.")
        .label_with(move |font, ink| {
            field_keycaps.unwrap_or_else(|| text(field_label).font(font).color(ink))
        })
        .on_press(on_press)
        .build(kit)
        .on_physical_input(|s: &mut State, event, _| s.capture_replay_shortcut(event))
        .key(key)
        .w(218.0)
        .h(32.0)
        .justify_start()
}

fn shortcut_seconds_select(
    kit: &Kit,
    s: &State,
    key: String,
    seconds: u32,
    on_choose: impl Fn(&mut State, u32) + Clone + 'static,
    overlays: &mut Vec<El>,
) -> El {
    const LABELS: [&str; 3] = ["30 seconds", "60 seconds", "120 seconds"];
    const VALUES: [u32; 3] = laqtah_contract::SAVE_SHORTCUT_SECONDS;
    let selected =
        LABELS.iter().zip(VALUES).find(|(_, value)| *value == seconds).map(|(label, _)| *label);
    let toggle_key = key.clone();
    let open = s.settings_menu.as_deref() == Some(key.as_str());
    Select::new(key, &LABELS)
        .appearance(SelectAppearance::Field)
        .width(132.0)
        .label("Clip length")
        .current(selected)
        .placeholder(format!("{seconds} seconds"))
        .disabled(s.connection != Connection::Ready)
        .open(open)
        .on_toggle(move |s: &mut State| {
            s.settings_menu = (s.settings_menu.as_deref() != Some(toggle_key.as_str()))
                .then(|| toggle_key.clone());
        })
        .on_close(|s: &mut State| s.settings_menu = None)
        .on_choose(move |s: &mut State, choice, _| {
            s.settings_menu = None;
            if let Some((_, value)) = LABELS.iter().zip(VALUES).find(|(label, _)| **label == choice)
            {
                on_choose(s, value);
            }
        })
        .build(kit, overlays)
}

/// The primary full-buffer save key. Shared by Settings → Desktop and the first-run setup so
/// both record the same shortcut through the same capture state.
fn primary_save_key_button(kit: &Kit, s: &State) -> El {
    let desktop = s.desktop.as_ref();
    let pending = desktop.is_some_and(|status| status.shortcut_pending);
    let online = s.connection == Connection::Ready;
    let primary = s.displayed_shortcuts().into_iter().find(|shortcut| shortcut.is_primary());
    let primary_trigger = primary.as_ref().map(|shortcut| shortcut.trigger.as_str());
    let primary_keys = primary_trigger.map_or_else(Vec::new, |trigger| {
        trigger
            .parse::<rune::Shortcut>()
            .map_or_else(|_| vec![trigger.to_owned()], |shortcut| shortcut.keycaps())
    });
    let capturing_primary = s.capturing_primary_shortcut();
    let field_keys = if capturing_primary {
        s.replay_shortcut_modifiers.map_or_else(Vec::new, rune::modifier_keycaps)
    } else {
        primary_keys
    };
    let field_label = if capturing_primary { "Press shortcut" } else { "Not registered" };
    let field_keycaps = (!field_keys.is_empty()).then(|| Keybind::new(&field_keys).build(kit));
    Button::new(format!(
        "Save replay shortcut, {}",
        if field_keys.is_empty() { field_label.to_owned() } else { field_keys.join(" ") }
    ))
    .variant(ButtonVariant::Outline)
    .help("Click, then press the keys. Esc clears every binding.")
    .disabled(!online || pending)
    .label_with(move |font, ink| {
        field_keycaps.unwrap_or_else(|| text(field_label).font(font).color(ink))
    })
    .on_press(State::begin_replay_shortcut_capture)
    .build(kit)
    .on_physical_input(|s: &mut State, event, _| s.capture_replay_shortcut(event))
    .key("configure-save-key")
    .w(218.0)
    .h(32.0)
    .justify_start()
}

fn settings_desktop(t: &tok::Theme, kit: &Kit, s: &State, overlays: &mut Vec<El>) -> El {
    let desktop = s.desktop.as_ref();
    let pending = desktop.is_some_and(|status| status.shortcut_pending);
    let online = s.connection == Connection::Ready;
    let displayed = s.displayed_shortcuts();
    let any_saved = desktop.is_some_and(|status| !status.shortcuts.is_empty());
    let mut shortcuts = vec![
        settings_row(t, "Global save key", primary_save_key_button(kit, s)),
        settings_message(
            "The primary key saves the full replay buffer. Clip keys save only their chosen length.",
            t.text_secondary,
        ),
    ];

    for (index, shortcut) in s.extra_shortcuts().iter().enumerate() {
        let trigger = shortcut.trigger.clone();
        let seconds = shortcut.seconds.unwrap_or(laqtah_contract::SAVE_SHORTCUT_SECONDS[0]);
        let capturing = s.capturing_extra_shortcut(&trigger);
        let capture_trigger = trigger.clone();
        let key_button = shortcut_key_button(
            kit,
            format!("shortcut-row-{index}-key"),
            Some(&trigger),
            capturing,
            s.replay_shortcut_modifiers,
            move |s: &mut State| s.begin_extra_shortcut_capture(seconds, capture_trigger.clone()),
        );
        let select_trigger = trigger.clone();
        let length = shortcut_seconds_select(
            kit,
            s,
            format!("shortcut-row-{index}-seconds"),
            seconds,
            move |s: &mut State, seconds| s.set_extra_shortcut_seconds(&select_trigger, seconds),
            overlays,
        );
        let remove_trigger = trigger.clone();
        let remove = Button::new("Remove")
            .variant(ButtonVariant::Ghost)
            .disabled(!online)
            .on_press(move |s: &mut State| s.remove_extra_shortcut(&remove_trigger))
            .build(kit)
            .key(format!("shortcut-row-{index}-remove"));
        shortcuts.push(settings_row(
            t,
            &format!("Clip key {}", index + 1),
            row().gap(8.0).center_y().child(length).child(key_button).child(remove),
        ));
    }

    for (index, draft) in s.shortcut_drafts.iter().enumerate() {
        let seconds = draft.seconds;
        let capturing = s.capturing_shortcut_draft(index);
        let key_button = shortcut_key_button(
            kit,
            format!("shortcut-draft-{index}-key"),
            None,
            capturing,
            s.replay_shortcut_modifiers,
            move |s: &mut State| s.begin_shortcut_draft_capture(index),
        );
        let length = shortcut_seconds_select(
            kit,
            s,
            format!("shortcut-draft-{index}-seconds"),
            seconds,
            move |s: &mut State, seconds| s.set_shortcut_draft_seconds(index, seconds),
            overlays,
        );
        let remove = Button::new("Remove")
            .variant(ButtonVariant::Ghost)
            .disabled(!online)
            .on_press(move |s: &mut State| s.remove_shortcut_draft(index))
            .build(kit)
            .key(format!("shortcut-draft-{index}-remove"));
        shortcuts.push(settings_row(
            t,
            &format!("New clip key {}", index + 1),
            row().gap(8.0).center_y().child(length).child(key_button).child(remove),
        ));
    }

    shortcuts.push(
        row()
            .w_full()
            .min_h(36.0)
            .px(12.0)
            .gap(8.0)
            .center_y()
            .justify_end()
            .child(
                Button::new("Add clip key")
                    .disabled(
                        !online
                            || pending
                            || s.shortcut_drafts.len() + displayed.len()
                                >= laqtah_contract::MAX_SAVE_SHORTCUTS,
                    )
                    .on_press(State::add_shortcut_draft)
                    .build(kit)
                    .key("shortcut-add"),
            )
            .child(
                Button::new("Clear all keys")
                    .variant(ButtonVariant::Ghost)
                    .disabled(!online || !(pending || any_saved))
                    .on_press(State::disable_shortcut)
                    .build(kit)
                    .key("disable-save-key"),
            ),
    );
    shortcuts.extend([
        settings_value(t, "Play / pause", "Space"),
        settings_value(t, "Mute preview", "M"),
        settings_value(t, "Seek back / forward", "← / →"),
    ]);
    for message in [
        desktop.and_then(|status| status.shortcut_error.as_deref()),
        s.replay_shortcut_error.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        shortcuts.push(settings_message(message, tok::accent(2, true)));
    }
    if pending {
        shortcuts.push(settings_message("Waiting for desktop approval…", t.text_secondary));
    }

    let mut desktop_rows = vec![
        settings_value(
            t,
            "Tray",
            if desktop.is_some_and(|status| status.tray) { "Available" } else { "Unavailable" },
        ),
        settings_value(
            t,
            "Notifications",
            if desktop.is_some_and(|status| status.notifications) {
                "Available"
            } else {
                "Unavailable"
            },
        ),
    ];
    if let Some(status) = desktop
        && let Some(message) = &status.notification_error
    {
        desktop_rows.push(settings_message(message, tok::accent(2, true)));
    }

    let save_sound = desktop.is_some_and(|status| status.save_sound);
    let save_sound_group = settings_group(
        t,
        "Save feedback",
        [
            settings_row(
                t,
                "Save sound",
                Switch::new(save_sound)
                    .standard()
                    .label("Save sound")
                    .hide_label()
                    .disabled(!online || desktop.is_none() || s.settings_saving)
                    .on_toggle(move |s: &mut State| s.set_save_sound(!save_sound))
                    .build(kit)
                    .key("settings-save-sound"),
            ),
            settings_message(
                "Play a short success or failure chime when a replay is saved.",
                t.text_secondary,
            ),
        ],
    );

    let autostart = desktop.is_some_and(|status| status.autostart);
    let mut startup_rows = vec![
        settings_row(
            t,
            "Start at login",
            Switch::new(autostart)
                .standard()
                .label("Start at login")
                .hide_label()
                .disabled(!online || desktop.is_none() || s.settings_saving)
                .on_toggle(move |s: &mut State| s.set_autostart(!autostart))
                .build(kit)
                .key("settings-autostart"),
        ),
        settings_message(
            "Keep the recorder and tray running after you log in. Laqtah starts without opening a window.",
            t.text_secondary,
        ),
    ];
    if let Some(error) = desktop.and_then(|status| status.autostart_error.as_deref()) {
        startup_rows.push(settings_message(error, tok::accent(2, true)));
    }
    let startup_group = settings_group(t, "Startup", startup_rows).key("settings-startup");

    col()
        .w_full()
        .gap(12.0)
        .child(settings_message(
            "These keys work from inside a game. Click a key field, then press the combination.",
            t.text_secondary,
        ))
        .child(settings_group(t, "Save keys", shortcuts).key("settings-shortcuts"))
        .child(save_sound_group)
        .child(startup_group)
        .child(settings_group(t, "Desktop", desktop_rows))
}

fn settings_appearance(t: &tok::Theme, kit: &Kit, s: &State) -> El {
    let appearance = s.appearance.appearance;
    let theme = s.appearance.theme;
    let motion = s.appearance.motion;
    let mut rows = vec![
        settings_row(
            t,
            "Appearance",
            appearance_picker(
                kit,
                "settings-appearance-mode",
                "Appearance",
                &AppearanceMode::LABELS,
                appearance as usize,
                |s, index| s.set_appearance(AppearanceMode::ALL[index]),
            ),
        ),
        settings_row(
            t,
            "Theme",
            appearance_picker(
                kit,
                "settings-theme-choice",
                "Theme",
                &ThemeChoice::LABELS,
                theme as usize,
                |s, index| s.set_theme(ThemeChoice::ALL[index]),
            ),
        ),
    ];
    // Keep the page compact: the preset row only exists while it has an effect.
    if theme == ThemeChoice::Palette {
        rows.push(settings_row(
            t,
            "Palette",
            appearance_picker(
                kit,
                "settings-palette-preset",
                "Palette",
                &PalettePreset::LABELS,
                s.appearance.palette as usize,
                |s, index| s.set_palette_preset(PalettePreset::ALL[index]),
            ),
        ));
    }
    rows.push(settings_row(
        t,
        "Motion",
        appearance_picker(
            kit,
            "settings-motion-choice",
            "Motion",
            &MotionChoice::LABELS,
            motion as usize,
            |s, index| s.set_motion(MotionChoice::ALL[index]),
        ),
    ));
    rows.push(settings_message(
        "System follows your desktop. Light and Dark also set the native window colours. Reduced motion keeps controls instant and turns off the library's moving hover preview.",
        t.text_secondary,
    ));
    settings_group(t, "Appearance", rows).key("settings-appearance-group")
}

/// A fitted segmented choice for the Appearance page. The control carries the settings key so
/// headless tests can press the same control a person sees.
fn appearance_picker(
    kit: &Kit,
    key: &'static str,
    label: &'static str,
    labels: &[&'static str],
    selected: usize,
    on_pick: impl Fn(&mut State, usize) + Clone + 'static,
) -> El {
    SegmentedControl::new(labels, Some(selected))
        .label(label)
        .fit()
        .on_pick(move |s: &mut State, index, _| on_pick(s, index))
        .build(kit)
        .key(key)
}

fn settings_environment(t: &tok::Theme, kit: &Kit, s: &State) -> El {
    let online = s.connection == Connection::Ready;
    let mut environment_rows = vec![settings_row(
        t,
        "Devices",
        Button::new("Refresh devices")
            .disabled(!online || s.settings_saving)
            .on_press(|s: &mut State| s.show(View::Settings))
            .build(kit)
            .key("settings-refresh-devices"),
    )];
    if let Some(caps) = &s.capabilities
        && let Some(warning) = &caps.audio_source_warning
    {
        environment_rows.push(settings_message(warning, tok::accent(3, true)));
    }
    if let Some(error) = &s.connection_error {
        environment_rows.push(settings_message(error, tok::accent(2, true)));
    }
    let engine = s
        .capabilities
        .as_ref()
        .map(|caps| format!("{} {}", caps.engine, caps.engine_version))
        .unwrap_or_else(|| "Unavailable".into());
    let library_root =
        s.library.as_ref().map(|info| info.root.clone()).unwrap_or_else(|| "Unavailable".into());
    let about_rows = vec![
        settings_value(t, "Laqtah version", env!("CARGO_PKG_VERSION")),
        settings_value(t, "Contract version", laqtah_contract::CONTRACT_VERSION.to_string()),
        settings_value(t, "Engine", engine),
        settings_value(t, "Library root", library_root),
    ];

    let setup_rows = vec![
        settings_row(
            t,
            "First-run setup",
            Button::new("Run setup again")
                .on_press(State::run_setup_again)
                .build(kit)
                .key("settings-run-onboarding"),
        ),
        settings_message(
            "Walk through capture, audio and the save key again. Saved clips and existing \
             settings are left as they are.",
            t.text_secondary,
        ),
    ];

    let mut update_rows = Vec::new();
    if let Some(status) = &s.update_status {
        let channel_labels: Vec<&str> =
            laqtah_contract::UpdateChannel::ALL.iter().map(|channel| channel.label()).collect();
        let selected = laqtah_contract::UpdateChannel::ALL
            .iter()
            .position(|channel| *channel == status.channel)
            .unwrap_or(0);
        update_rows.push(settings_row(
            t,
            "Channel",
            SegmentedControl::new(&channel_labels, Some(selected))
                .on_pick(|s: &mut State, index, _| {
                    s.set_update_channel(laqtah_contract::UpdateChannel::ALL[index])
                })
                .build(kit)
                .key("settings-update-channel"),
        ));
        let automatic = status.enabled;
        update_rows.push(settings_row(
            t,
            "Automatic checks",
            Switch::new(automatic)
                .standard()
                .label("Automatic checks")
                .hide_label()
                .disabled(!online || s.settings_saving)
                .on_toggle(move |s: &mut State| s.set_update_enabled(!automatic))
                .build(kit)
                .key("settings-update-automatic"),
        ));
        update_rows.push(settings_value(
            t,
            "Last checked",
            status.last_check_unix.map(relative_time).unwrap_or_else(|| "Never".into()),
        ));
        if let Some(update) = &status.available {
            update_rows.push(settings_value(t, "Available", format!("Laqtah {}", update.version)));
            if !update.notes.trim().is_empty() {
                update_rows.push(settings_message(update.notes.trim(), t.text_secondary));
            }
            if !update.changes.is_empty() {
                update_rows.push(settings_message("Changes since your build:", t.text_secondary));
                for (index, change) in update.changes.iter().enumerate() {
                    let url = change.url.clone();
                    update_rows.push(settings_row(
                        t,
                        "",
                        Button::new(change.title.clone())
                            .variant(ButtonVariant::GhostFaint)
                            .control_size(ControlSize::Small)
                            .on_press(move |_s: &mut State, tx: &mut rune::Tx| {
                                let _ = tx.open_url(&url);
                            })
                            .build(kit)
                            .key(format!("settings-update-change-{index}")),
                    ));
                }
            }
            let url = update.url.clone();
            update_rows.push(settings_row(
                t,
                "Update",
                Button::new("Update")
                    .disabled(!online || url.trim().is_empty())
                    .on_press(move |_s: &mut State, tx: &mut rune::Tx| {
                        let _ = tx.open_url(&url);
                    })
                    .build(kit)
                    .key("settings-update-open"),
            ));
            if let Some(notes_url) = update.full_notes_url() {
                let notes_url = notes_url.to_owned();
                update_rows.push(settings_row(
                    t,
                    "Full release notes",
                    Button::new("Open full notes")
                        .disabled(!online)
                        .on_press(move |_s: &mut State, tx: &mut rune::Tx| {
                            let _ = tx.open_url(&notes_url);
                        })
                        .build(kit)
                        .key("settings-update-full-notes"),
                ));
            }
            let version = update.version.clone();
            update_rows.push(settings_row(
                t,
                "Skip this version",
                Button::new("Skip")
                    .disabled(!online)
                    .on_press(move |s: &mut State| s.skip_update(version.clone()))
                    .build(kit)
                    .key("settings-update-skip"),
            ));
        } else if let Some(error) = &status.error {
            update_rows.push(settings_message(error, tok::accent(2, true)));
        } else if status.last_check_unix.is_some() {
            update_rows.push(settings_value(t, "Status", "Up to date"));
        }
        update_rows.push(settings_row(
            t,
            "Check now",
            Button::new(if s.update_checking { "Checking…" } else { "Check for updates" })
                .disabled(!online || s.update_checking || s.running() || s.exporting)
                .on_press(State::check_for_updates)
                .build(kit)
                .key("settings-update-check"),
        ));
        if !status.enabled {
            update_rows.push(settings_message(
                "Automatic checks are off. Check for updates still works manually.",
                t.text_secondary,
            ));
        }
    } else {
        update_rows.push(settings_message(
            if online {
                "Update status has not loaded yet."
            } else {
                "Connect to the recorder to check for updates."
            },
            t.text_secondary,
        ));
    }

    let mut page = col()
        .w_full()
        .gap(12.0)
        .child(settings_group(t, "Environment", environment_rows))
        .child(settings_group(t, "Setup", setup_rows).key("settings-setup"))
        .child(settings_group(t, "Updates", update_rows).key("settings-updates"));
    if let Some(status) = &s.update_status {
        page = page.child(release_notes_group(t, kit, s, status).key("settings-whats-new"));
    }
    page.child(settings_group(t, "About", about_rows).key("settings-about"))
}

fn release_notes_group(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    status: &laqtah_contract::UpdateStatus,
) -> El {
    let notes = status.release_notes.trim();
    let mut rows = vec![settings_row(
        t,
        "This build",
        row()
            .gap(8.0)
            .center_y()
            .child(
                text(format!("Laqtah {}", status.version))
                    .font(type_::BODY)
                    .color(t.text_secondary)
                    .wrap(),
            )
            .child(
                Button::new(if s.update_notes_open { "Hide notes" } else { "What's new" })
                    .disabled(notes.is_empty())
                    .on_press(State::toggle_update_notes)
                    .build(kit)
                    .key("settings-whats-new-toggle"),
            ),
    )];
    if s.update_notes_open {
        rows.push(release_notes_body(notes, kit));
    }
    settings_group(t, "What's new", rows)
}

fn release_notes_body(notes: &str, kit: &Kit) -> El {
    col()
        .key("settings-whats-new-notes")
        .w_full()
        .padding(12.0)
        .child(Markdown::new(notes).key("settings-whats-new-markdown").selectable(true).build(kit))
}

// ------------------------------------------------------------------ pieces

/// The small "Game · 12:34" line under the recording status. The buffer percentage is not
/// repeated here; the timer measures the session, not the replay window.
pub(crate) fn session_line(capture: &laqtah_contract::CaptureState) -> String {
    let game = capture
        .settings
        .as_ref()
        .and_then(|settings| settings.game_name.as_deref())
        .or(capture.detected_game.as_deref())
        .map(str::trim)
        .filter(|game| !game.is_empty())
        .unwrap_or("No game detected");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let elapsed = capture.started_at_unix.map_or(0, |started| now.saturating_sub(started));
    format!("{game} · {}", duration_label(elapsed as f64))
}

struct StatusCopy {
    title: String,
    detail: Option<String>,
    color: Color,
}

fn status_copy(t: &tok::Theme, s: &State) -> StatusCopy {
    let status = s.status();
    let color = if s.connection == Connection::Offline {
        tok::accent(2, true)
    } else {
        match status {
            CaptureStatus::Stopped => t.indicator,
            CaptureStatus::Starting | CaptureStatus::Filling => tok::accent(3, true),
            CaptureStatus::Ready => tok::accent(4, true),
            CaptureStatus::Recording => tok::accent(2, true),
            CaptureStatus::Saving => tok::accent(0, true),
            CaptureStatus::Failed => tok::accent(2, true),
        }
    };

    if s.connection == Connection::Offline {
        return StatusCopy {
            title: "Recorder offline".into(),
            detail: s.connection_error.clone(),
            color,
        };
    }
    if s.connection == Connection::Connecting {
        return StatusCopy {
            title: "Opening the recorder".into(),
            detail: None,
            color: tok::accent(3, true),
        };
    }

    let title = match s.pending {
        Some(Pending::Start) => "Starting recorder".to_string(),
        Some(Pending::Stop) => "Stopping recorder".into(),
        Some(Pending::Save) => "Saving replay".into(),
        _ => match status {
            CaptureStatus::Stopped => "Ready when you are".into(),
            CaptureStatus::Starting => "Starting recorder".into(),
            CaptureStatus::Filling => "Filling the buffer".into(),
            CaptureStatus::Ready => "Ready to save".into(),
            CaptureStatus::Recording => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|duration| duration.as_secs())
                    .unwrap_or(0);
                let elapsed = s
                    .capture
                    .as_ref()
                    .and_then(|capture| capture.started_at_unix)
                    .map_or(0, |started| now.saturating_sub(started));
                format!("Recording session · {}", duration_label(elapsed as f64))
            }
            CaptureStatus::Saving => "Saving replay".into(),
            CaptureStatus::Failed => "Recording failed".into(),
        },
    };
    let detail = if s.pending.is_none() && status == CaptureStatus::Failed {
        Some(
            s.capture
                .as_ref()
                .and_then(|capture| capture.error.clone())
                .unwrap_or_else(|| "The recorder stopped unexpectedly.".into()),
        )
    } else {
        None
    };
    StatusCopy { title, detail, color }
}

fn page_header(t: &tok::Theme, title: &str, subtitle: &str, right: El) -> El {
    let mut heading =
        col().grow(1.0).min_w(0.0).gap(3.0).child(text(title).font(DISPLAY).color(t.text));
    if !subtitle.is_empty() {
        heading = heading.child(text(subtitle).font(SUBTITLE).color(t.text_secondary).truncate());
    }
    row().w_full().min_w(0.0).gap(12.0).center_y().child(heading).child(right)
}

fn section(t: &tok::Theme, title: &str) -> El {
    col()
        .padding(16.0)
        .gap(7.0)
        .radius(tok::radius::LG)
        .fill(t.card)
        .border(1.0, t.card_border)
        .child(text(title).font(type_::TITLE).color(t.text))
}

fn chip(kit: &Kit, label: &str, fg: Color) -> El {
    let variant = if fg == tok::accent(2, true) {
        BadgeVariant::Danger
    } else if fg == tok::accent(3, true) {
        BadgeVariant::Warning
    } else if fg == tok::accent(4, true) {
        BadgeVariant::Success
    } else {
        BadgeVariant::Neutral
    };
    Badge::new(label).variant(variant).standard().build(kit)
}

fn dot(color: Color) -> El {
    el().w(8.0).h(8.0).radius(4.0).fill(color)
}

fn text_button(
    kit: &Kit,
    key: &'static str,
    label: &'static str,
    on_press: impl Fn(&mut State) + 'static,
) -> El {
    Button::new(label)
        .variant(ButtonVariant::GhostFaint)
        .control_size(ControlSize::Small)
        .on_press(on_press)
        .build(kit)
        .key(key)
}

pub(crate) fn notice_bar(kit: &Kit, notice: &crate::state::Notice) -> El {
    let mut callout = if notice.error { Callout::danger() } else { Callout::success() }
        .description(&notice.message);
    if !notice.actions.is_empty() {
        let mut actions = row().gap(6.0).center_y();
        for action in &notice.actions {
            actions = actions.child(match action {
                crate::state::NoticeAction::ShowClip(clip_id) => {
                    let clip_id = clip_id.clone();
                    Button::new("Show in library")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut State| s.show_saved_clip(clip_id.clone()))
                        .build(kit)
                        .key("notice-show-clip")
                }
                crate::state::NoticeAction::OpenFolder(path) => {
                    let path = path.clone();
                    Button::new("Open folder")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut State| s.open_notice_folder(path.clone()))
                        .build(kit)
                        .key("notice-open-folder")
                }
                crate::state::NoticeAction::RestoreClip(clip_id) => {
                    let clip_id = clip_id.clone();
                    Button::new("Undo")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut State| s.restore_deleted_clip(clip_id.clone()))
                        .build(kit)
                        .key("notice-undo")
                }
                crate::state::NoticeAction::RestoreDraft(draft) => {
                    let draft = draft.clone();
                    Button::new("Undo")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut State| s.restore_deleted_draft(draft.clone()))
                        .build(kit)
                        .key("notice-undo")
                }
            });
        }
        callout = callout.action(actions);
    }
    callout.build(kit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_library_keeps_cards_small_as_the_window_grows() {
        assert_eq!(library_columns(680.0), 2);
        assert_eq!(library_columns(1036.0), 3);
        assert_eq!(library_columns(1087.9), 3);
        assert_eq!(library_columns(1088.0), 4);
        assert_eq!(library_columns(1100.0), 4);
        assert_eq!(library_columns(1660.0), 6);
        assert_eq!(library_columns(4000.0), 8);
    }
}
