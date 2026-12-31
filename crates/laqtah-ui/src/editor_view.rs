//! The Rune timeline editor: media assets, preview with draggable text overlays, contextual
//! inspector, multi-track timeline and export dialog.

use crate::editor::{
    AudioDragEdge, EditorResize, EditorSelection, EditorTab, GRAPHIC_SWATCHES, InspectorTab,
    MAX_TIMELINE_ZOOM, MIN_TIMELINE_ZOOM, STICKER_GROUPS, STICKERS, TEXT_STYLES, TEXT_SWATCHES,
    TimelineClipDrag, audio_track_for, audio_track_label, audio_waveform_envelope,
    waveform_display_level, waveform_envelope_points, waveform_ribbon_points,
};
use crate::state::{Connection, Notice, State, clip_title, duration_label};
use laqtah_contract::{
    EditModel, EditSegment, ExportDestination, ExportFormat, ExportFps, ExportPreset,
    ExportResolution, GraphicKind, GraphicOverlay, PreparedClip, ShapeKind, TextFont,
    TransitionKind,
};
use rune::tok;
use rune::{
    Color, Cursor, Cx, DragPayload, El, Family, Icon, PayloadHover, Phase, PointerEvent, ScrollPos,
    ScrollSpec, SurfaceFit, TextStyle, col, el, row, text,
};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Dialog, IconButton, IconButtonVariant, Kit, Progress,
    SegmentedControl, Slider, Switch, TextInput,
};

const TOOLBAR_H: f32 = 52.0;
const SPLITTER: f32 = 6.0;
const ASSETS_RAIL_W: f32 = 72.0;
const INSPECTOR_RAIL_W: f32 = 72.0;
pub(crate) const TL_PAD: f32 = 14.0;
const RULER_H: f32 = 28.0;
const TRACK_GAP: f32 = 4.0;
const TEXT_LANE_H: f32 = 38.0;
const VIDEO_LANE_H: f32 = 64.0;
const AUDIO_LANE_H: f32 = 44.0;
const TIMELINE_PAD_Y: f32 = 8.0;
const TRANSPORT_H: f32 = 48.0;
const EDITOR_TEXT_SCALE: f32 = 1.22;

const TITLE: TextStyle = TextStyle::new(16.0, 600.0);
const SUBTITLE: TextStyle = TextStyle::new(14.0, 500.0);
const CAPTION: TextStyle = TextStyle::new(12.5, 500.0);
const TINY: TextStyle = TextStyle::new(11.0, 500.0);
const MONO: TextStyle = TextStyle::new(14.0, 550.0);
const TINY_MONO: TextStyle = TextStyle::new(11.0, 550.0);
const SECTION: TextStyle = TextStyle::new(12.5, 650.0);

pub(crate) static ICON_BACK: Icon = Icon {
    name: "editor-back",
    view: 24.0,
    body: r#"<path d="M15 18l-6-6 6-6" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub(crate) static ICON_PANEL: Icon = Icon {
    name: "editor-panel",
    view: 24.0,
    body: r#"<rect x="3" y="4" width="18" height="16" rx="2.5" fill="none" stroke="currentColor" stroke-width="1.7"/><path d="M9 4v16" fill="none" stroke="currentColor" stroke-width="1.7"/>"#,
};
pub(crate) static ICON_UNDO: Icon = Icon {
    name: "editor-undo",
    view: 24.0,
    body: r#"<path d="M9 14 4 9l5-5M4 9h10a6 6 0 0 1 0 12h-3" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub(crate) static ICON_REDO: Icon = Icon {
    name: "editor-redo",
    view: 24.0,
    body: r#"<path d="m15 14 5-5-5-5M20 9H10a6 6 0 0 0 0 12h3" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
pub(crate) static ICON_EXPORT: Icon = Icon {
    name: "editor-export",
    view: 24.0,
    body: r#"<path d="M12 15V3m0 0L7.5 7.5M12 3l4.5 4.5M5 15v4a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2v-4" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static ICON_ZOOM_OUT: Icon = Icon {
    name: "editor-zoom-out",
    view: 24.0,
    body: r#"<circle cx="10.5" cy="10.5" r="6.2" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M15.2 15.2 20.5 20.5M7.6 10.5h5.8" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
};
static ICON_ZOOM_IN: Icon = Icon {
    name: "editor-zoom-in",
    view: 24.0,
    body: r#"<circle cx="10.5" cy="10.5" r="6.2" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M15.2 15.2 20.5 20.5M7.6 10.5h5.8M10.5 7.6v5.8" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
};
static ICON_FIT: Icon = Icon {
    name: "editor-fit",
    view: 24.0,
    body: r#"<path d="M8 4H4v4M16 4h4v4M8 20H4v-4M16 20h4v-4M4 12h16" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static ICON_BLUR: Icon = Icon {
    name: "editor-blur",
    view: 24.0,
    body: r#"<circle cx="12" cy="12" r="8" fill="none" stroke="currentColor" stroke-width="1.8" stroke-dasharray="2.4 2.6"/><circle cx="12" cy="12" r="3" fill="currentColor"/>"#,
};
static ICON_INFO: Icon = Icon {
    name: "editor-info",
    view: 24.0,
    body: r#"<circle cx="12" cy="12" r="8.5" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M12 10.5V17M12 7.2v.2" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>"#,
};
static ICON_MOTION: Icon = Icon {
    name: "editor-motion",
    view: 24.0,
    body: r#"<path d="M4 17c3.5-.5 4.5-10 9-10 2.2 0 3.5 1.4 3.5 3.3 0 3-4 4-4 6.7 0 1.8 1.7 3 4.5 3" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/><circle cx="18.5" cy="7" r="1.6" fill="currentColor"/>"#,
};
static ICON_CLOCK: Icon = Icon {
    name: "editor-clock",
    view: 24.0,
    body: r#"<circle cx="12" cy="12" r="8.5" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M12 7.5V12l3.5 2.2" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static ICON_PLAY: Icon = Icon {
    name: "editor-play",
    view: 24.0,
    body: r#"<path d="M8 5v14l11-7z" fill="currentColor"/>"#,
};
static ICON_PAUSE: Icon = Icon {
    name: "editor-pause",
    view: 24.0,
    body: r#"<path d="M6 19h4V5H6v14zm8-14v14h4V5h-4z" fill="currentColor"/>"#,
};
static ICON_STEP_BACK: Icon = Icon {
    name: "editor-step-back",
    view: 24.0,
    body: r#"<path d="M18 19 8 12l10-7z" fill="currentColor"/><path d="M5 5v14" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>"#,
};
static ICON_STEP_FORWARD: Icon = Icon {
    name: "editor-step-forward",
    view: 24.0,
    body: r#"<path d="m6 5 10 7-10 7z" fill="currentColor"/><path d="M19 5v14" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>"#,
};

static ICON_SPLIT: Icon = Icon {
    name: "editor-split",
    view: 24.0,
    body: r#"<circle cx="6" cy="6" r="2.6" fill="none" stroke="currentColor" stroke-width="2"/><circle cx="6" cy="18" r="2.6" fill="none" stroke="currentColor" stroke-width="2"/><path d="M20 4 8.12 15.88M14.47 14.48 20 20M8.12 8.12 12 12" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>"#,
};
static ICON_DUPLICATE: Icon = Icon {
    name: "editor-duplicate",
    view: 24.0,
    body: r#"<rect x="9" y="9" width="11" height="11" rx="2" fill="none" stroke="currentColor" stroke-width="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1" fill="none" stroke="currentColor" stroke-width="2"/>"#,
};
static ICON_TRASH: Icon = Icon {
    name: "editor-trash",
    view: 24.0,
    body: r#"<path d="M3 6h18M8 6V4a1 1 0 0 1 1-1h6a1 1 0 0 1 1 1v2M19 6l-1 14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2L5 6M10 11v6M14 11v6" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static ICON_TEXT: Icon = Icon {
    name: "editor-text",
    view: 24.0,
    body: r#"<path d="M4 7V4h16v3M9 20h6M12 4v16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static ICON_CLOSE: Icon = Icon {
    name: "editor-close",
    view: 24.0,
    body: r#"<path d="M6 6l12 12M18 6 6 18" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
};
static ICON_PLUS: Icon = Icon {
    name: "editor-plus",
    view: 24.0,
    body: r#"<path d="M12 5v14M5 12h14" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>"#,
};
static ICON_FILM: Icon = Icon {
    name: "editor-film",
    view: 24.0,
    body: r#"<rect x="3" y="4" width="18" height="16" rx="2" fill="none" stroke="currentColor" stroke-width="1.7"/><path d="M7 4v16M17 4v16M3 9h4M3 15h4M17 9h4M17 15h4" fill="none" stroke="currentColor" stroke-width="1.5"/>"#,
};

static ICON_GRAPHIC: Icon = Icon {
    name: "editor-graphic",
    view: 24.0,
    body: r#"<rect x="3" y="3" width="9" height="9" rx="1.5" fill="none" stroke="currentColor" stroke-width="1.8"/><circle cx="16.5" cy="16.5" r="4.5" fill="none" stroke="currentColor" stroke-width="1.8"/>"#,
};
static ICON_CAPTION: Icon = Icon {
    name: "editor-caption",
    view: 24.0,
    body: r#"<rect x="3" y="5" width="18" height="14" rx="2.5" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M7 11.5h4M13 11.5h4M7 15h2.5M12.5 15H17" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
};
static ICON_SLIDERS: Icon = Icon {
    name: "editor-sliders",
    view: 24.0,
    body: r#"<path d="M4 7h10M18 7h2M4 17h2M10 17h10" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/><circle cx="16" cy="7" r="2" fill="none" stroke="currentColor" stroke-width="1.8"/><circle cx="8" cy="17" r="2" fill="none" stroke="currentColor" stroke-width="1.8"/>"#,
};
static ICON_AUDIO: Icon = Icon {
    name: "editor-audio",
    view: 24.0,
    body: r#"<path d="M4 9v6h3.5l4.5 3.8V5.2L7.5 9H4z" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round"/><path d="M15.5 9a4.2 4.2 0 0 1 0 6M18.3 6.4a8 8 0 0 1 0 11.2" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/>"#,
};
static ICON_MUTED: Icon = Icon {
    name: "editor-muted",
    view: 24.0,
    body: r#"<path d="M16.5 12c0-1.77-1.02-3.29-2.5-4.03v2.21l2.45 2.45c.03-.2.05-.41.05-.63zm2.5 0c0 .94-.2 1.82-.54 2.64l1.51 1.51C20.63 14.91 21 13.5 21 12c0-4.28-2.99-7.86-7-8.77v2.06c2.89.86 5 3.54 5 6.71s-2.11 5.85-5 6.71v2.06c1.38-.31 2.63-.95 3.69-1.81L19.73 21 21 19.73l-9-9L4.27 3 3 4.27 7.73 9H3v6h4l5 5v-6.73l4.25 4.25c-.67.52-1.42.93-2.25 1.18v2.06c1.38-.31 2.63-.95 3.69-1.81L19.73 21 21 19.73l-9-9L4.27 3zM12 4L9.91 6.09 12 8.18V4z" fill="currentColor"/>"#,
};
static ICON_LINK: Icon = Icon {
    name: "editor-link",
    view: 24.0,
    body: r#"<path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

fn hex(value: &str) -> Color {
    rune::color::hex(value).unwrap_or(Color::WHITE)
}

fn family(font: TextFont) -> Family {
    match font {
        TextFont::Sans => Family::Sans,
        TextFont::Mono => Family::Mono,
        TextFont::Serif => Family::Named("Noto Serif"),
    }
}

fn timecode(seconds: f64) -> String {
    let seconds = if seconds.is_finite() { seconds.max(0.0) } else { 0.0 };
    let minutes = (seconds / 60.0).floor() as u64;
    let rest = seconds - minutes as f64 * 60.0;
    format!("{minutes}:{rest:04.1}")
}

/// Arrow-key step on the timeline: 0.1 s, or 1 s with Shift.
fn timeline_key_delta(event: &rune::KeyEvent) -> Option<f64> {
    let step = if event.mods.shift { 1.0 } else { 0.1 };
    match &event.key {
        rune::Key::Left => Some(-step),
        rune::Key::Right => Some(step),
        _ => None,
    }
}

fn timeline_activate_key(event: &rune::KeyEvent) -> bool {
    match &event.key {
        rune::Key::Enter => true,
        rune::Key::Text(key) => key == " ",
        _ => false,
    }
}

fn timeline_delete_key(event: &rune::KeyEvent) -> bool {
    matches!(&event.key, rune::Key::Delete | rune::Key::Backspace)
}

fn ruler_label(seconds: f64) -> String {
    let seconds = seconds.max(0.0);
    let minutes = (seconds / 60.0).floor() as u64;
    let secs = (seconds - minutes as f64 * 60.0).round() as u64;
    format!("{minutes}:{secs:02}")
}

fn tick_step(total: f64) -> f64 {
    let candidates = [0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0];
    for step in candidates {
        if total / step <= 8.0 {
            return step;
        }
    }
    1200.0
}

/// A small time progress line under the header while an export runs.
pub(crate) fn view(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    cx: &mut Cx<State>,
    overlays: &mut Vec<El>,
) -> El {
    // The editor is used full-window; a slightly larger control scale keeps the asset
    // library, inspector and timeline readable on high-resolution displays.
    let scaled_kit = kit.with_text_scale(EDITOR_TEXT_SCALE);
    let kit = &scaled_kit;
    let mut root = col().key("editor-page").grow(1.0).min_w(0.0).min_h(0.0).w_full().fill(t.bg);
    if let Some(notice) = &s.notice {
        root =
            root.child(row().w_full().px(14.0).pb(8.0).child(crate::view::notice_bar(kit, notice)));
    }
    if !s.editor_ready() {
        let offline = s.connection != crate::state::Connection::Ready;
        let title = if offline { "Recorder offline" } else { "Opening clip" };
        let detail = if offline {
            "Connect to the recorder to edit clips."
        } else {
            "Preparing the clip and preview…"
        };
        return root.child(
            col()
                .key("editor-loading")
                .grow(1.0)
                .center()
                .gap(6.0)
                .padding(28.0)
                .child(text(title).font(TextStyle::new(17.0, 650.0)).color(t.text))
                .child(text(detail).font(SUBTITLE).color(t.text_secondary)),
        );
    }

    let mut body = row().grow(1.0).min_w(0.0).min_h(0.0).w_full();
    if s.editor.assets_open {
        body = body.child(assets(t, kit, s)).child(resize_handle_column(
            t,
            kit,
            s,
            "editor-resize-assets",
            EditorResize::Assets,
            "Resize assets panel",
        ));
    }
    body = body.child(stage_column(t, kit, s, cx));
    root = root.child(body);
    root = root.child(timeline(t, kit, s, cx));
    if s.editor.export_open {
        export_dialog(t, kit, s, overlays);
    }
    if let Some(menu) = s.editor.context_menu {
        context_menu(t, kit, s, menu, overlays);
    }
    root
}

fn resize_handle_column(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    key: &'static str,
    pane: EditorResize,
    label: &'static str,
) -> El {
    let active = s.editor.layout_drag == Some(pane);
    el().key(key)
        .w(SPLITTER)
        .h_full()
        .shrink_by(0.0)
        .cursor(Cursor::ResizeColumn)
        .role("separator")
        .label(label)
        .fill(if active { kit.c.text_accent.alpha(0.12) } else { Color::TRANSPARENT })
        .hover(t.hover)
        .on_drag(move |s: &mut State, drag, _| match drag.phase {
            Phase::Down => {
                if drag.clicks >= 2 {
                    s.editor_reset_layout(pane);
                } else {
                    s.editor_begin_layout_drag(pane);
                }
            }
            Phase::Move => s.editor_drag_layout(pane, drag.dx, drag.dy),
            Phase::Up => s.editor_finish_layout_drag(drag.cancelled()),
        })
        .center()
        .child(
            el().w(1.0)
                .h_full()
                .shrink_by(0.0)
                .fill(if active { kit.c.text_accent } else { t.card_border })
                .inert()
                .a11y_hidden(),
        )
}

fn resize_handle_row(t: &tok::Theme, kit: &Kit, s: &State, panel_h: f32) -> El {
    let active = s.editor.layout_drag == Some(EditorResize::Timeline);
    el().key("editor-resize-timeline")
        .w_full()
        .h(SPLITTER)
        .shrink_by(0.0)
        .cursor(Cursor::ResizeRow)
        .role("separator")
        .label("Resize timeline")
        .fill(if active { kit.c.text_accent.alpha(0.12) } else { Color::TRANSPARENT })
        .hover(t.hover)
        .on_drag(move |s: &mut State, drag, _| match drag.phase {
            Phase::Down => {
                if drag.clicks >= 2 {
                    s.editor_reset_layout(EditorResize::Timeline);
                } else {
                    s.editor_begin_timeline_resize(panel_h);
                }
            }
            Phase::Move => s.editor_drag_layout(EditorResize::Timeline, drag.dx, drag.dy),
            Phase::Up => s.editor_finish_layout_drag(drag.cancelled()),
        })
        .center()
        .child(
            el().w_full()
                .h(1.0)
                .shrink_by(0.0)
                .fill(if active { kit.c.text_accent } else { t.card_border })
                .inert()
                .a11y_hidden(),
        )
}

// ── header ─────────────────────────────────────────────────────────────────

// ── assets panel ───────────────────────────────────────────────────────────

fn assets(t: &tok::Theme, kit: &Kit, s: &State) -> El {
    let content = match s.editor.tab {
        EditorTab::Media => media_tab(t, kit, s),
        EditorTab::Text => text_tab(t, kit, s),
        EditorTab::Graphics => graphics_tab(t, kit, s),
        EditorTab::Captions => captions_tab(t, kit, s),
    };
    let assets_w = s.editor_layout().0;
    row()
        .key("editor-assets")
        .w(assets_w)
        .shrink_by(0.0)
        .h_full()
        .min_h(0.0)
        .fill(t.card)
        .child(assets_rail(t, kit, s))
        .child(
            col()
                .key("editor-assets-content")
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .min_h(0.0)
                .role("tabpanel")
                .label("Asset library")
                .child(content),
        )
}

fn assets_rail(t: &tok::Theme, kit: &Kit, s: &State) -> El {
    col()
        .key("editor-assets-rail")
        .w(ASSETS_RAIL_W)
        .shrink_by(0.0)
        .h_full()
        .min_h(0.0)
        .py(10.0)
        .px(7.0)
        .gap(3.0)
        .role("tablist")
        .label("Asset tabs")
        .fill(t.bg)
        .border_sides([0.0, 1.0, 0.0, 0.0], t.card_border)
        .child(rail_tab(t, kit, s, EditorTab::Media, &ICON_FILM, "Media", "media"))
        .child(rail_tab(t, kit, s, EditorTab::Text, &ICON_TEXT, "Text", "text"))
        .child(rail_tab(t, kit, s, EditorTab::Graphics, &ICON_GRAPHIC, "Graphics", "graphics"))
        .child(rail_tab(t, kit, s, EditorTab::Captions, &ICON_CAPTION, "Captions", "captions"))
}

fn rail_tab(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    tab: EditorTab,
    icon: &'static Icon,
    label: &'static str,
    key: &'static str,
) -> El {
    let active = s.editor.tab == tab;
    col()
        .key(format!("editor-tab-{key}"))
        .w_full()
        .h(62.0)
        .shrink_by(0.0)
        .radius(10.0)
        .center()
        .gap(1.0)
        .cursor(Cursor::Pointer)
        .role("tab")
        .label(label)
        .checked(active)
        .focusable(true)
        .fill(if active { kit.c.text_accent.alpha(0.14) } else { Color::TRANSPARENT })
        .hover(t.hover)
        .on_press(move |s: &mut State| s.editor_set_tab(tab))
        .child(rune::icon(icon, 27.0).color(if active {
            kit.c.text_accent
        } else {
            t.text_secondary
        }))
        .child(
            text(label)
                .font(TextStyle::new(8.5, if active { 650.0 } else { 500.0 }))
                .color(if active { kit.c.text_accent } else { t.text_secondary }),
        )
}

fn pane_header(t: &tok::Theme, title: &str, subtitle: &str) -> El {
    col()
        .w_full()
        .gap(2.0)
        .child(text(title).font(TextStyle::new(16.0, 650.0)).color(t.text).truncate())
        .child(text(subtitle).font(TINY).color(t.text_secondary).wrap())
}

fn pane_header_row(t: &tok::Theme, title: &str, meta: &str) -> El {
    row()
        .w_full()
        .gap(7.0)
        .center_y()
        .child(text(title).font(TextStyle::new(16.0, 650.0)).color(t.text))
        .child(text(meta).font(TINY).color(t.text_secondary))
}

fn media_tab(t: &tok::Theme, kit: &Kit, s: &State) -> El {
    let ready = s.editor_ready();
    let online = s.connection == Connection::Ready;
    let can_add = ready && online;
    let field_w = (s.editor_layout().0 - ASSETS_RAIL_W - 26.0).max(120.0);
    let mut body = col()
        .key("editor-media-tab")
        .w_full()
        .h_full()
        .min_h(0.0)
        .accepts_extensions(&["mp4", "mov", "mkv", "webm", "m4v", "avi"])
        .on_drop_files(|s: &mut State, files, _| {
            let Some(path) = files.first() else { return };
            match path.clone().into_os_string().into_string() {
                Ok(path) => s.editor_request_external_clip(path),
                Err(_) => s.notice = Some(Notice::error("The video path must be valid Unicode.")),
            }
        })
        .child(
            col()
                .w_full()
                .px(13.0)
                .pt(13.0)
                .pb(8.0)
                .gap(8.0)
                .child(pane_header_row(t, "Library", &format!("{} clips", s.clips.len())))
                .child(
                    Button::new("Import or drag file")
                        .icon(&ICON_PLUS)
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .disabled(!ready)
                        .on_press(|s: &mut State, tx: &mut rune::Tx| {
                            s.editor_choose_external_clip(tx)
                        })
                        .build(kit)
                        .key("editor-import-video")
                        .w_full(),
                ),
        );
    body = body.child(
        col().w_full().px(13.0).pb(8.0).child(
            TextInput::new(&s.editor.media_search)
                .width(Some(field_w))
                .placeholder("Search clips…")
                .on_edit(|s: &mut State| &mut s.editor.media_search)
                .on_change(|_: &mut State, _| {})
                .build(kit)
                .key("editor-media-search"),
        ),
    );
    let query = s.editor.media_search.text.trim().to_lowercase();
    let matching: Vec<&laqtah_contract::ClipSummary> = s
        .clips
        .iter()
        .filter(|clip| {
            if query.is_empty() {
                return true;
            }
            let title = clip_title(clip).to_lowercase();
            let game = clip.game.as_deref().unwrap_or_default().to_lowercase();
            title.contains(&query) || game.contains(&query)
        })
        .collect();
    let columns = if field_w >= 220.0 { 2 } else { 1 };
    let card_w = if columns == 2 { ((field_w - 8.0) / 2.0).max(96.0) } else { field_w };
    let thumb_h = (card_w * 9.0 / 16.0).clamp(64.0, 150.0);
    let mut list = col().w_full().gap(10.0);
    for pair in matching.chunks(columns) {
        let mut grid_row = row().w_full().gap(8.0).items_start();
        for &clip in pair {
            let active = s.selected_clip.as_deref() == Some(clip.clip_id.as_str());
            let in_timeline = clip_in_timeline(s, &clip.clip_id);
            grid_row = grid_row.child(media_clip_card(
                t,
                kit,
                s,
                clip,
                active,
                in_timeline,
                can_add,
                card_w,
                thumb_h,
            ));
        }
        list = list.child(grid_row);
    }
    if matching.is_empty() {
        list = list.child(
            col().w_full().padding(12.0).child(
                text(if s.clips.is_empty() {
                    "No clips in the library yet. Use Import or drag file to add a video."
                } else {
                    "No clips match your search."
                })
                .font(CAPTION)
                .color(t.text_secondary)
                .wrap(),
            ),
        );
    }
    body = body.child(
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .px(7.0)
            .pb(8.0)
            .scroll(ScrollSpec { stick_bottom: false })
            .child(list),
    );
    body
}

fn clip_in_timeline(s: &State, clip_id: &str) -> bool {
    let Some(edits) = &s.edits else { return false };
    let source = if edits.clip_id == clip_id {
        Some(0)
    } else {
        edits
            .sources
            .iter()
            .position(|source| source == clip_id)
            .and_then(|index| u16::try_from(index + 1).ok())
    };
    source.is_some_and(|source| {
        (edits.segments.is_empty() && source == 0)
            || edits.segments.iter().any(|span| span.source == source)
    })
}

fn media_drag_preview(s: &State, clip_id: &str) -> El {
    let mut preview = el()
        .w(118.0)
        .h(66.0)
        .radius(8.0)
        .clip_rounded(8.0)
        .fill(Color::BLACK.alpha(0.9))
        .border(1.5, Color::WHITE.alpha(0.38))
        .shadow(12.0, 24.0, Color::BLACK.alpha(0.42));
    if let Some(image) = s.thumbnails.get(clip_id) {
        preview = preview.child(
            el().absolute(0.0, 0.0).w_full().h_full().pixels_fit(image.pixels(), SurfaceFit::Fill),
        );
    } else {
        preview = preview.child(
            el().absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .center()
                .child(rune::icon(&ICON_FILM, 22.0).color(Color::WHITE.alpha(0.72))),
        );
    }
    preview
}

#[allow(clippy::too_many_arguments)]
fn media_clip_card(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    clip: &laqtah_contract::ClipSummary,
    active: bool,
    in_timeline: bool,
    can_add: bool,
    card_w: f32,
    thumb_h: f32,
) -> El {
    let clip_id = clip.clip_id.clone();
    let title = clip_title(clip);
    let duration = clip.duration_seconds;
    let can_drag = can_add && duration.is_finite() && duration > 0.01;
    let press_id = clip_id.clone();
    let drag_id = clip_id.clone();
    let drag_title = title.clone();
    let preview_id = clip_id.clone();
    let add_clip = clip.clone();
    let mut thumb = el()
        .key(format!("editor-clip-thumb-{clip_id}"))
        .w_full()
        .h(thumb_h)
        .radius(10.0)
        .clip_rounded(10.0)
        .fill(t.bg)
        .border(
            if active { 1.5 } else { 1.0 },
            if active { kit.c.text_accent } else { t.card_border },
        );
    if let Some(image) = s.thumbnails.get(&clip_id) {
        thumb = thumb.child(
            el().absolute(0.0, 0.0).w_full().h_full().pixels_fit(image.pixels(), SurfaceFit::Fill),
        );
    } else {
        thumb = thumb.child(
            el().absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .center()
                .child(rune::icon(&ICON_FILM, 22.0).color(t.text_secondary)),
        );
    }
    if in_timeline {
        thumb = thumb.child(
            el().key(format!("editor-clip-in-timeline-{clip_id}"))
                .absolute(7.0, 7.0)
                .radius(6.0)
                .px(6.0)
                .py(2.0)
                .fill(Color::WHITE.alpha(0.92))
                .inert()
                .a11y_hidden()
                .child(text("In Timeline").font(TextStyle::new(9.0, 650.0)).color(Color::BLACK)),
        );
    }
    thumb = thumb.child(
        el().absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .justify_end()
            .items_end()
            .padding(6.0)
            .inert()
            .a11y_hidden()
            .child(
                el().px(5.0)
                    .py(2.0)
                    .radius(4.0)
                    .fill(Color::BLACK.alpha(0.72))
                    .child(text(duration_label(duration)).font(TINY_MONO).color(Color::WHITE)),
            ),
    );
    let mut label_row = row()
        .key(format!("editor-clip-label-{clip_id}"))
        .w_full()
        .h(24.0)
        .gap(4.0)
        .center_y()
        .child(
            text(title.clone())
                .font(CAPTION)
                .color(if active { kit.c.text_accent } else { t.text })
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    if !active && can_add {
        label_row = label_row.child(
            IconButton::new(&ICON_PLUS)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .size_px(22.0, 22.0)
                .help("Append this clip to the end of the timeline")
                .on_press(move |s: &mut State| s.editor_add_library_clip(&add_clip))
                .build(kit)
                .key(format!("editor-add-clip-{clip_id}")),
        );
    }
    col()
        .key(format!("editor-clip-{clip_id}"))
        .w(card_w)
        .gap(4.0)
        .radius(10.0)
        .role("button")
        .label(format!("Clip {title}"))
        .focusable(true)
        .cursor(if can_drag {
            Cursor::Grab
        } else if active {
            Cursor::Default
        } else {
            Cursor::Pointer
        })
        .hover(t.hover)
        .on_press(move |s: &mut State| {
            if !active {
                s.editor_open_clip(press_id.clone());
            }
        })
        .on_drag_payload(move |s: &State| {
            if !can_drag || !s.editor_ready() || s.connection != Connection::Ready {
                return None;
            }
            Some(DragPayload::new(TimelineClipDrag {
                clip_id: drag_id.clone(),
                duration,
                title: drag_title.clone(),
            }))
        })
        .drag_preview(move |s: &State| media_drag_preview(s, &preview_id))
        .drag_preview_opacity(0.94)
        .on_payload_drag_end(|s: &mut State, _, _| s.editor_set_clip_drop_time(None))
        .child(thumb)
        .child(label_row)
}

fn text_style_card(
    t: &tok::Theme,
    kit: &Kit,
    index: usize,
    style: &crate::editor::TextStylePreset,
    active: bool,
    ready: bool,
) -> El {
    let mut card = col()
        .key(format!("editor-text-style-{index}"))
        .grow(1.0)
        .min_w(0.0)
        .h(70.0)
        .padding(8.0)
        .gap(4.0)
        .radius(10.0)
        .fill(if active { kit.c.text_accent.alpha(0.11) } else { t.bg.alpha(0.72) })
        .border(
            if active { 1.5 } else { 1.0 },
            if active { kit.c.text_accent.alpha(0.75) } else { t.card_border },
        )
        .cursor(if ready { Cursor::Pointer } else { Cursor::Default })
        .hover(t.hover)
        .role("button")
        .label(format!("Add text style {}", style.name))
        .focusable(true)
        .on_press(move |s: &mut State| {
            if s.editor_ready() {
                s.editor_add_text_style(index);
            }
        })
        .child(
            el().grow(1.0).min_h(0.0).radius(5.0).fill(hex("#1a1d24")).center().child(
                text(style.sample)
                    .font(
                        TextStyle::new((style.size * 230.0).clamp(13.0, 25.0), style.weight as f32)
                            .family(family(style.font)),
                    )
                    .color(hex(style.color))
                    .truncate(),
            ),
        )
        .child(
            row()
                .w_full()
                .gap(4.0)
                .center_y()
                .child(
                    text(style.name)
                        .font(TINY)
                        .color(t.text_secondary)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    text(if active { "Default" } else { "" })
                        .font(TextStyle::new(8.5, 650.0))
                        .color(kit.c.text_accent),
                ),
        );
    if !ready {
        card = card.opacity(0.55);
    }
    card
}

fn text_tab(t: &tok::Theme, kit: &Kit, s: &State) -> El {
    let ready = s.editor_ready();
    let mut grid = col().w_full().gap(6.0);
    for pair in 0..5 {
        let first = pair * 2;
        let second = first + 1;
        grid = grid.child(
            row()
                .w_full()
                .gap(6.0)
                .child(text_style_card(
                    t,
                    kit,
                    first,
                    &TEXT_STYLES[first],
                    s.editor.last_text_style == first,
                    ready,
                ))
                .child(text_style_card(
                    t,
                    kit,
                    second,
                    &TEXT_STYLES[second],
                    s.editor.last_text_style == second,
                    ready,
                )),
        );
    }
    let mut overlays = col().w_full().gap(3.0);
    if let Some(edits) = &s.edits {
        if edits.texts.is_empty() {
            overlays = overlays.child(
                text("No text overlays yet. Pick a style above to add one at the playhead.")
                    .font(CAPTION)
                    .color(t.text_secondary)
                    .wrap(),
            );
        }
        for overlay in &edits.texts {
            let id = overlay.id.clone();
            let selected = s.editor.selection == EditorSelection::Text(id.clone());
            let label = if overlay.text.trim().is_empty() {
                "Text".to_string()
            } else {
                overlay.text.lines().next().unwrap_or("Text").to_string()
            };
            let mut item = row()
                .key(format!("editor-text-item-{id}"))
                .w_full()
                .gap(7.0)
                .center_y()
                .padding(6.0)
                .radius(8.0)
                .role("button")
                .label(format!("Select text {label}"))
                .focusable(true)
                .cursor(Cursor::Pointer)
                .hover(t.hover)
                .on_press(move |s: &mut State| s.editor_select_text(&id));
            if selected {
                item = item.fill(t.control_off);
            }
            item = item
                .child(rune::icon(&ICON_TEXT, 12.0).color(t.text_secondary))
                .child(text(label).font(CAPTION).color(t.text).grow(1.0).min_w(0.0).truncate())
                .child(
                    text(format!("{:.1}s", overlay.end - overlay.start))
                        .font(TINY_MONO)
                        .color(t.text_secondary),
                );
            overlays = overlays.child(item);
        }
    }
    col()
        .key("editor-text-tab")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(col().w_full().px(13.0).pt(13.0).pb(9.0).child(pane_header(
            t,
            "Text",
            "Pick a style at the playhead, then tune it in the inspector.",
        )))
        .child(
            col()
                .key("editor-text-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .px(11.0)
                .pb(12.0)
                .gap(8.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .child(grid)
                .child(text("On the timeline").font(SECTION).color(t.text_secondary))
                .child(overlays),
        )
}

fn graphic_name(graphic: &GraphicOverlay) -> String {
    match graphic.kind {
        GraphicKind::Image => {
            let file = graphic.path.rsplit(['/', '\\']).next().unwrap_or("Image");
            if file.trim().is_empty() { "Image".to_string() } else { format!("Image · {file}") }
        }
        GraphicKind::Sticker => format!("Sticker {}", graphic.sticker),
        GraphicKind::Shape => format!("Shape · {}", graphic.shape.label()),
        GraphicKind::BlurBox => "Blur box".to_string(),
    }
}

fn graphics_tab(t: &tok::Theme, kit: &Kit, s: &State) -> El {
    let ready = s.editor_ready();
    let field_w = (s.editor_layout().0 - ASSETS_RAIL_W - 26.0).max(120.0);
    let category = s.editor.sticker_category.min(STICKER_GROUPS.len() - 1);
    let query = s.editor.sticker_search.text.trim().to_lowercase();
    let seg_w = ((field_w - 4.0) / STICKER_GROUPS.len() as f32).clamp(32.0, 120.0);
    let mut categories =
        SegmentedControl::new(&["Top", "Arrow", "Shape", "Mark", "Icon"], Some(category))
            .label("Sticker categories")
            .width(None)
            .segment_size(seg_w, 32.0);
    categories = categories.on_pick(|s: &mut State, index, _| {
        s.editor.sticker_category = index.min(STICKER_GROUPS.len() - 1);
        s.editor.sticker_search = rune::TextEdit::new("");
    });
    let mut sticker_grid = col().w_full().gap(5.0);
    let mut any_match = false;
    let mut offset = 0usize;
    for (group_index, group) in STICKER_GROUPS.iter().enumerate() {
        let group_match = query.is_empty()
            || group.name.to_lowercase().contains(&query)
            || ["top", "arrow", "shape", "mark", "icon"]
                .get(group_index)
                .is_some_and(|label| label.contains(&query));
        let include_group = if query.is_empty() { group_index == category } else { group_match };
        if include_group {
            any_match = true;
            let entries: Vec<(usize, &str)> = group
                .glyphs
                .iter()
                .enumerate()
                .filter(|(_, symbol)| query.is_empty() || query.as_str() == **symbol || group_match)
                .map(|(local, symbol)| (offset + local, *symbol))
                .collect();
            for chunk in entries.chunks(4) {
                let mut sticker_row = row().w_full().gap(5.0);
                for (global_index, symbol) in chunk {
                    let pressed = (*symbol).to_string();
                    sticker_row =
                        sticker_row.child(
                            el().key(format!("editor-add-sticker-{global_index}"))
                                .grow(1.0)
                                .min_w(0.0)
                                .h(46.0)
                                .radius(9.0)
                                .center()
                                .fill(t.bg.alpha(0.72))
                                .border(1.0, t.card_border)
                                .hover(t.hover)
                                .cursor(if ready { Cursor::Pointer } else { Cursor::Default })
                                .role("button")
                                .label(format!("Add sticker {symbol}"))
                                .focusable(true)
                                .on_press(move |s: &mut State| {
                                    if s.editor_ready() {
                                        s.editor_add_sticker(&pressed);
                                    }
                                })
                                .child(
                                    text(*symbol)
                                        .font(TextStyle::new(23.0, 650.0))
                                        .color(if ready { t.text } else { t.text_secondary }),
                                ),
                        );
                }
                let missing = 4usize.saturating_sub(chunk.len());
                for _ in 0..missing {
                    sticker_row = sticker_row.child(el().grow(1.0).min_w(0.0));
                }
                sticker_grid = sticker_grid.child(sticker_row);
            }
        }
        offset += group.glyphs.len();
    }
    if !any_match {
        sticker_grid = sticker_grid.child(
            text("No stickers match that search.").font(CAPTION).color(t.text_secondary).wrap(),
        );
    }
    let mut list = col().w_full().gap(3.0);
    if let Some(edits) = &s.edits {
        if edits.graphics.is_empty() {
            list = list.child(
                text("No graphics yet. Add a shape, sticker, image or blur box.")
                    .font(CAPTION)
                    .color(t.text_secondary)
                    .wrap(),
            );
        }
        for graphic in &edits.graphics {
            let id = graphic.id.clone();
            let select_id = id.clone();
            let selected = s.editor.selection == EditorSelection::Graphic(id.clone());
            let mut item = row()
                .key(format!("editor-graphic-item-{id}"))
                .w_full()
                .gap(7.0)
                .center_y()
                .padding(6.0)
                .radius(8.0)
                .role("button")
                .label(format!("Select {}", graphic_name(graphic)))
                .focusable(true)
                .cursor(Cursor::Pointer)
                .hover(t.hover)
                .on_press(move |s: &mut State| {
                    s.editor_select(EditorSelection::Graphic(select_id.clone()));
                })
                .child(rune::icon(&ICON_GRAPHIC, 12.0).color(t.text_secondary))
                .child(
                    text(graphic_name(graphic))
                        .font(CAPTION)
                        .color(t.text)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    text(format!("{:.1}s", graphic.end - graphic.start))
                        .font(TINY_MONO)
                        .color(t.text_secondary),
                );
            if selected {
                item = item.fill(t.control_off);
            }
            list = list.child(item);
        }
    }
    col()
        .key("editor-graphics-tab")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(col().w_full().px(13.0).pt(13.0).pb(9.0).child(pane_header(
            t,
            "Graphics",
            "Shapes, stickers, images and blur boxes at the playhead.",
        )))
        .child(
            col()
                .key("editor-graphics-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .px(11.0)
                .pb(12.0)
                .gap(9.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .child(text("Shape").font(SECTION).color(t.text_secondary))
                .child(
                    col()
                        .w_full()
                        .gap(6.0)
                        .child(
                            Button::new("Rectangle")
                                .variant(ButtonVariant::Outline)
                                .control_size(ControlSize::Small)
                                .disabled(!ready)
                                .on_press(|s: &mut State| s.editor_add_shape(ShapeKind::Rectangle))
                                .build(kit)
                                .key("editor-add-shape-rect")
                                .w_full(),
                        )
                        .child(
                            Button::new("Ellipse")
                                .variant(ButtonVariant::Outline)
                                .control_size(ControlSize::Small)
                                .disabled(!ready)
                                .on_press(|s: &mut State| s.editor_add_shape(ShapeKind::Ellipse))
                                .build(kit)
                                .key("editor-add-shape-ellipse")
                                .w_full(),
                        ),
                )
                .child(
                    col()
                        .w_full()
                        .gap(6.0)
                        .child(
                            Button::new("Blur box")
                                .variant(ButtonVariant::Outline)
                                .control_size(ControlSize::Small)
                                .disabled(!ready)
                                .on_press(|s: &mut State| s.editor_add_blur_box())
                                .build(kit)
                                .key("editor-add-blur-box")
                                .w_full(),
                        )
                        .child(
                            Button::new("Image…")
                                .variant(ButtonVariant::Outline)
                                .control_size(ControlSize::Small)
                                .disabled(!ready)
                                .on_press(|s: &mut State, tx: &mut rune::Tx| {
                                    s.editor_choose_image(tx)
                                })
                                .build(kit)
                                .key("editor-add-image")
                                .w_full(),
                        ),
                )
                .child(text("Stickers").font(SECTION).color(t.text_secondary))
                .child(categories.build(kit).key("editor-sticker-categories").w_full())
                .child(
                    TextInput::new(&s.editor.sticker_search)
                        .width(Some(field_w))
                        .placeholder("Search stickers…")
                        .on_edit(|s: &mut State| &mut s.editor.sticker_search)
                        .on_change(|_: &mut State, _| {})
                        .build(kit)
                        .key("editor-sticker-search"),
                )
                .child(sticker_grid)
                .child(text("On the timeline").font(SECTION).color(t.text_secondary))
                .child(list),
        )
}

fn caption_style_card(
    t: &tok::Theme,
    kit: &Kit,
    index: usize,
    style: laqtah_contract::CaptionStyle,
    active: bool,
    ready: bool,
) -> El {
    let (bg, fg, label_color, weight, align_left) = match style {
        laqtah_contract::CaptionStyle::Classic => {
            (Color::BLACK.alpha(0.58), Color::WHITE, Color::WHITE, 650.0, false)
        }
        laqtah_contract::CaptionStyle::Boxed => {
            (Color::BLACK.alpha(0.86), Color::WHITE, Color::WHITE, 650.0, false)
        }
        laqtah_contract::CaptionStyle::Bold => {
            (Color::TRANSPARENT, hex("#ffd166"), hex("#ffd166"), 800.0, false)
        }
        laqtah_contract::CaptionStyle::LowerThird => {
            (Color::BLACK.alpha(0.68), Color::WHITE, Color::WHITE, 600.0, true)
        }
        laqtah_contract::CaptionStyle::Minimal => {
            (Color::TRANSPARENT, Color::WHITE, t.text_secondary, 500.0, false)
        }
        laqtah_contract::CaptionStyle::Highlight => {
            (hex("#ffd166"), hex("#14151a"), hex("#ffd166"), 700.0, false)
        }
    };
    let sample = match style {
        laqtah_contract::CaptionStyle::LowerThird => "Lower third",
        laqtah_contract::CaptionStyle::Highlight => "Highlight",
        _ => "Caption line",
    };
    let mut caption_plate =
        row().w_full().grow(1.0).center_y().radius(4.0).fill(bg).padding(3.0).child(
            text(sample)
                .font(TextStyle::new(10.0, weight))
                .color(fg)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        );
    if align_left {
        caption_plate = caption_plate.justify_start();
    } else {
        caption_plate = caption_plate.justify_center();
    }
    let preview = row()
        .w_full()
        .grow(1.0)
        .center_y()
        .radius(5.0)
        .fill(hex("#1a1d24"))
        .padding(3.0)
        .child(caption_plate);
    let mut card = col()
        .key(format!("editor-caption-style-{index}"))
        .grow(1.0)
        .min_w(0.0)
        .h(62.0)
        .padding(6.0)
        .gap(3.0)
        .radius(9.0)
        .fill(if active { kit.c.text_accent.alpha(0.11) } else { t.bg.alpha(0.72) })
        .border(
            if active { 1.5 } else { 1.0 },
            if active { kit.c.text_accent.alpha(0.75) } else { t.card_border },
        )
        .cursor(if ready { Cursor::Pointer } else { Cursor::Default })
        .hover(t.hover)
        .role("button")
        .label(format!("Use caption style {}", style.label()))
        .focusable(true)
        .on_press(move |s: &mut State| {
            if s.editor_ready() {
                s.editor_set_caption_style(style);
            }
        })
        .child(preview)
        .child(
            row()
                .w_full()
                .gap(4.0)
                .child(
                    text(style.label())
                        .font(TextStyle::new(9.5, 550.0))
                        .color(label_color)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    text(if active { "Default" } else { "" })
                        .font(TextStyle::new(8.5, 650.0))
                        .color(kit.c.text_accent),
                ),
        );
    if !ready {
        card = card.opacity(0.55);
    }
    card
}

fn captions_tab(t: &tok::Theme, kit: &Kit, s: &State) -> El {
    let ready = s.editor_ready();
    let has_captions = s.edits.as_ref().is_some_and(|edits| !edits.captions.is_empty());
    let active_style = s
        .edits
        .as_ref()
        .map_or(laqtah_contract::CaptionStyle::Classic, |edits| edits.settings.caption_style);
    let mut styles = col().w_full().gap(6.0);
    for pair in 0..3 {
        let first = pair * 2;
        let second = first + 1;
        let all = laqtah_contract::CaptionStyle::ALL;
        styles = styles.child(
            row()
                .w_full()
                .gap(6.0)
                .child(caption_style_card(
                    t,
                    kit,
                    first,
                    all[first],
                    active_style == all[first],
                    ready,
                ))
                .child(caption_style_card(
                    t,
                    kit,
                    second,
                    all[second],
                    active_style == all[second],
                    ready,
                )),
        );
    }
    let mut list = col().w_full().gap(3.0);
    if let Some(edits) = &s.edits {
        if edits.captions.is_empty() {
            list = list.child(
                text("No captions yet. Add a cue or import an SRT file.")
                    .font(CAPTION)
                    .color(t.text_secondary)
                    .wrap(),
            );
        }
        for cue in &edits.captions {
            let id = cue.id.clone();
            let select_id = id.clone();
            let selected = s.editor.selection == EditorSelection::Caption(id.clone());
            let label = if cue.text.trim().is_empty() {
                "Caption".to_string()
            } else {
                cue.text.lines().next().unwrap_or("Caption").to_string()
            };
            let mut item = row()
                .key(format!("editor-caption-item-{id}"))
                .w_full()
                .gap(7.0)
                .center_y()
                .padding(6.0)
                .radius(8.0)
                .role("button")
                .label(format!("Select caption {label}"))
                .focusable(true)
                .cursor(Cursor::Pointer)
                .hover(t.hover)
                .on_press(move |s: &mut State| {
                    s.editor_select(EditorSelection::Caption(select_id.clone()));
                })
                .child(
                    el().px(5.0)
                        .py(2.0)
                        .radius(4.0)
                        .fill(t.control_off)
                        .child(text(timecode(cue.start)).font(TINY_MONO).color(t.text)),
                )
                .child(text(label).font(CAPTION).color(t.text).grow(1.0).min_w(0.0).truncate())
                .child(
                    text(format!("{:.1}s", cue.end - cue.start))
                        .font(TINY_MONO)
                        .color(t.text_secondary),
                );
            if selected {
                item = item.fill(t.control_off);
            }
            list = list.child(item);
        }
    }
    col()
        .key("editor-captions-tab")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(
            col()
                .w_full()
                .px(13.0)
                .pt(13.0)
                .pb(9.0)
                .gap(8.0)
                .child(pane_header(
                    t,
                    "Captions",
                    "Pick a style, then add or import caption cues at the playhead.",
                ))
                .child(
                    col()
                        .w_full()
                        .gap(6.0)
                        .child(
                            Button::new("Add caption")
                                .icon(&ICON_CAPTION)
                                .variant(ButtonVariant::Outline)
                                .control_size(ControlSize::Small)
                                .disabled(!ready)
                                .on_press(|s: &mut State| s.editor_add_caption())
                                .build(kit)
                                .key("editor-add-caption")
                                .w_full(),
                        )
                        .child(
                            Button::new("Import SRT…")
                                .variant(ButtonVariant::Outline)
                                .control_size(ControlSize::Small)
                                .disabled(!ready)
                                .on_press(|s: &mut State, tx: &mut rune::Tx| {
                                    s.editor_choose_import_srt(tx)
                                })
                                .build(kit)
                                .key("editor-import-srt")
                                .w_full(),
                        )
                        .child(
                            Button::new("Export SRT…")
                                .variant(ButtonVariant::Outline)
                                .control_size(ControlSize::Small)
                                .disabled(!has_captions)
                                .on_press(|s: &mut State, tx: &mut rune::Tx| {
                                    s.editor_choose_export_srt(tx)
                                })
                                .build(kit)
                                .key("editor-export-srt")
                                .w_full(),
                        ),
                ),
        )
        .child(
            col()
                .key("editor-captions-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .px(11.0)
                .pb(12.0)
                .gap(8.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .child(text("Style").font(SECTION).color(t.text_secondary))
                .child(styles)
                .child(text("Cues").font(SECTION).color(t.text_secondary))
                .child(list),
        )
}

/// Frame-aspect and background controls shown in the editor's title bar.
pub(crate) fn aspect_controls(kit: &Kit, s: &State) -> El {
    let Some(edits) = &s.edits else {
        return row().key("editor-aspect-controls").center_y();
    };
    let aspect = edits.settings.aspect;
    let aspect_index = laqtah_contract::FrameAspect::ALL
        .iter()
        .position(|candidate| *candidate == aspect)
        .unwrap_or(0);
    let compact = s.window.0 > 0.0 && s.window.0 < 980.0;
    let labels: &[&str] = if compact {
        &["Orig", "16:9", "9:16", "1:1"]
    } else {
        &["Original", "16:9", "9:16", "1:1"]
    };
    let segment_w = if compact { 48.0 } else { 76.0 };
    let mut controls = row().key("editor-aspect-controls").gap(4.0).center_y().child(
        SegmentedControl::new(labels, Some(aspect_index))
            .label("Frame aspect")
            .segment_size(segment_w, 30.0)
            .on_pick(|s: &mut State, index, _| {
                if let Some(aspect) = laqtah_contract::FrameAspect::ALL.get(index).copied() {
                    s.editor_set_aspect(aspect);
                }
            })
            .build(kit)
            .key("editor-aspect")
            .no_window_drag(),
    );
    if aspect != laqtah_contract::FrameAspect::Original {
        let blur = edits.settings.background_blur;
        controls = controls.child(
            IconButton::new(&ICON_BLUR)
                .variant(if blur {
                    IconButtonVariant::Ghost
                } else {
                    IconButtonVariant::GhostMuted
                })
                .control_size(ControlSize::Small)
                .help(if blur { "Blurred background on" } else { "Blurred background off" })
                .on_press(|s: &mut State| {
                    let current =
                        s.edits.as_ref().is_some_and(|edits| edits.settings.background_blur);
                    s.editor_set_background_blur(!current);
                })
                .build(kit)
                .checked(blur)
                .key("editor-aspect-blur")
                .no_window_drag(),
        );
    }
    controls
}

// ── stage, preview, transport, inspector ───────────────────────────────────

fn stage_column(t: &tok::Theme, kit: &Kit, s: &State, cx: &mut Cx<State>) -> El {
    // The inspector is contextual: it opens only when something is selected so an empty
    // timeline uses the full workspace for the preview.
    let mut column = row()
        .key("editor-stage-row")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .child(stage(t, kit, s, cx));
    if !matches!(s.editor.selection, EditorSelection::None) {
        column = column
            .child(resize_handle_column(
                t,
                kit,
                s,
                "editor-resize-inspector",
                EditorResize::Inspector,
                "Resize inspector",
            ))
            .child(inspector(t, kit, s));
    }
    column
}

/// Fits a source picture inside the frame, centred, as a proportion of the frame size.
fn fit_in_frame(source_aspect: f32, frame_w: f32, frame_h: f32) -> (f32, f32) {
    let source_aspect = source_aspect.clamp(0.1, 10.0);
    let frame_aspect = (frame_w / frame_h.max(1.0)).clamp(0.1, 10.0);
    if source_aspect > frame_aspect {
        (frame_w, frame_w / source_aspect)
    } else {
        (frame_h * source_aspect, frame_h)
    }
}

/// The kept span active at a timeline moment, with its index.
fn span_at_playhead(edits: &EditModel, playhead: f64) -> Option<(usize, EditSegment)> {
    let spans = edits.spans();
    let video_total: f64 = spans.iter().map(|span| span.gap_before.max(0.0) + span.length()).sum();
    let mut cursor = 0.0;
    let mut last = None;
    for (index, span) in spans.iter().enumerate() {
        cursor += span.gap_before.max(0.0);
        let start = cursor;
        let length = span.length();
        let end = start + length;
        if (start - 1e-9..end - 1e-9).contains(&playhead) {
            return Some((index, *span));
        }
        if playhead >= start - 1e-9 && (playhead - end).abs() < 1e-6 {
            last = Some((index, *span));
        }
        cursor = end;
    }
    if (playhead - video_total).abs() <= 1e-5 {
        last.or_else(|| spans.last().copied().map(|span| (spans.len() - 1, span)))
    } else {
        None
    }
}

/// The black/white dip overlay at the playhead for global fades and span transitions.
fn preview_dip(edits: &EditModel, playhead: f64) -> Option<(Color, f32)> {
    let total = edits.duration();
    if total <= 0.0 {
        return None;
    }
    let mut best: Option<(Color, f32)> = None;
    let mut consider = |color: Color, alpha: f64| {
        let alpha = alpha.clamp(0.0, 1.0) as f32;
        if alpha > 0.015 && best.is_none_or(|(_, old)| alpha > old) {
            best = Some((color, alpha));
        }
    };
    let fade_in = f64::from(edits.settings.fade_in).min(total);
    if fade_in > 0.01 && playhead < fade_in {
        consider(Color::BLACK, 1.0 - playhead / fade_in);
    }
    let fade_out = f64::from(edits.settings.fade_out).min(total);
    if fade_out > 0.01 && playhead > total - fade_out {
        consider(Color::BLACK, (playhead - (total - fade_out)) / fade_out);
    }
    let spans = edits.spans();
    let mut base = 0.0;
    for (index, span) in spans.iter().enumerate() {
        base += span.gap_before.max(0.0) + span.length();
        if index + 1 >= spans.len() {
            break;
        }
        if span.transition != laqtah_contract::TransitionKind::None
            && spans[index + 1].gap_before <= 0.001
        {
            let half = span.transition_seconds / 2.0;
            let before = half.min(span.length());
            let after = half.min(span.length()).min(spans[index + 1].length());
            let alpha = if playhead <= base && playhead > base - before {
                Some((playhead - (base - before)) / before)
            } else if playhead > base && playhead < base + after {
                Some(1.0 - (playhead - base) / after)
            } else {
                None
            };
            if let Some(alpha) = alpha {
                let color = if span.transition == laqtah_contract::TransitionKind::FadeWhite {
                    Color::WHITE
                } else {
                    Color::BLACK
                };
                consider(color, alpha);
            }
        }
    }
    best
}

fn stage(t: &tok::Theme, kit: &Kit, s: &State, cx: &mut Cx<State>) -> El {
    let Some(prepared) = &s.prepared else {
        return col().grow(1.0).min_w(0.0).min_h(0.0);
    };
    let Some(edits) = &s.edits else {
        return col().grow(1.0).min_w(0.0).min_h(0.0);
    };
    let [avail_w, avail_h] = cx
        .layout_size("editor-stage-area")
        .map(|size| [size[0], size[1]])
        .unwrap_or([820.0, 420.0]);
    let source_aspect = if prepared.width > 0 && prepared.height > 0 {
        prepared.width as f32 / prepared.height as f32
    } else {
        16.0 / 9.0
    };
    let aspect = edits.settings.aspect.ratio().unwrap_or(source_aspect).clamp(0.3, 4.0);
    let inner_w = (avail_w - 36.0).max(180.0);
    let inner_h = (avail_h - TRANSPORT_H - 28.0).max(110.0);
    let picture_w = (inner_h * aspect).min(inner_w).max(160.0);
    let picture_h = (picture_w / aspect).max(90.0);
    let playhead = s.playhead().clamp(0.0, edits.duration());
    let active = span_at_playhead(edits, playhead);
    let forced_shape =
        edits.settings.aspect.ratio().is_some_and(|ratio| (ratio - source_aspect).abs() > 0.01);
    let active_source_aspect = active
        .and_then(|(_, span)| {
            if span.source == 0 {
                Some(source_aspect)
            } else {
                edits
                    .sources
                    .get(usize::from(span.source) - 1)
                    .and_then(|id| s.editor.extra_sources.get(id))
                    .filter(|clip| clip.width > 0 && clip.height > 0)
                    .map(|clip| clip.width as f32 / clip.height as f32)
            }
        })
        .unwrap_or(source_aspect);
    let active_transform = active.map(|(_, span)| span.transform).unwrap_or_default();
    let t_scale = if active_transform.scale.is_finite() {
        active_transform.scale.clamp(0.1, 8.0)
    } else {
        1.0
    };
    let t_rotation = if active_transform.rotation.is_finite() {
        active_transform.rotation.to_radians()
    } else {
        0.0
    };
    let t_offset_x = if active_transform.offset_x.is_finite() {
        active_transform.offset_x.clamp(-0.5, 0.5)
    } else {
        0.0
    };
    let t_offset_y = if active_transform.offset_y.is_finite() {
        active_transform.offset_y.clamp(-0.5, 0.5)
    } else {
        0.0
    };
    let (fit_w, fit_h) = fit_in_frame(active_source_aspect, picture_w, picture_h);

    let mut picture = el()
        .key("editor-picture")
        .w(picture_w)
        .h(picture_h)
        .radius(10.0)
        .clip_rounded(10.0)
        .fill(Color::BLACK)
        .shadow(12.0, 30.0, Color::BLACK.alpha(0.35))
        .border(1.0, t.card_border);

    let pixels_ready = s
        .preview
        .as_ref()
        .is_some_and(|preview| preview.pixels().size().0 > 0 && preview.pixels().size().1 > 0);
    if pixels_ready && let Some(preview) = &s.preview {
        if forced_shape && edits.settings.background_blur {
            picture = picture.child(
                el().key("editor-preview-backdrop")
                    .absolute(0.0, 0.0)
                    .w_full()
                    .h_full()
                    .pixels_fit(preview.pixels(), SurfaceFit::Fill)
                    .blur(18.0)
                    .inert()
                    .a11y_hidden(),
            );
        }
        picture = picture.child(
            el().key("editor-preview-frame")
                .absolute(0.0, 0.0)
                .w(picture_w)
                .h(picture_h)
                .origin(0.5, 0.5)
                .scale_xy(t_scale, t_scale)
                .rotate(t_rotation)
                .offset(t_offset_x * picture_w, t_offset_y * picture_h)
                .child(
                    el().absolute(0.0, 0.0)
                        .w_full()
                        .h_full()
                        .pixels_fit(preview.pixels(), SurfaceFit::Fit),
                ),
        );
    } else if let Some(clip) = s.selected()
        && let Some(image) = s.thumbnails.get(&clip.clip_id)
    {
        picture = picture.child(
            el().key("editor-preview-poster")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .pixels_fit(image.pixels(), SurfaceFit::Fit)
                .opacity(0.55),
        );
    } else {
        picture = picture.child(
            col()
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .center()
                .child(text("Loading preview…").font(CAPTION).color(Color::WHITE.alpha(0.6))),
        );
    }
    if edits.gap_at(playhead).is_some() {
        picture = picture.child(
            el().key("editor-preview-gap")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .fill(Color::BLACK)
                .inert()
                .a11y_hidden(),
        );
    }
    if let Some(preview) = &s.preview
        && let Some(error) = preview.error()
    {
        picture = picture.child(
            col()
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .center()
                .padding(20.0)
                .child(text(error).font(CAPTION).color(Color::WHITE.alpha(0.85)).wrap()),
        );
    }

    // Selected video segment transform box and interactive handles.
    if let Some((active_index, _span)) = active
        && s.editor.selection == EditorSelection::Segment(active_index)
        && edits.gap_at(playhead).is_none()
    {
        let box_w = (fit_w * t_scale).max(12.0);
        let box_h = (fit_h * t_scale).max(12.0);
        let center_x = picture_w / 2.0 + t_offset_x * picture_w;
        let center_y = picture_h / 2.0 + t_offset_y * picture_h;
        let left = center_x - box_w / 2.0;
        let top = center_y - box_h / 2.0;
        let mut box_el = el()
            .key("editor-video-transform-box")
            .absolute(left, top)
            .w(box_w)
            .h(box_h)
            .origin(0.5, 0.5)
            .rotate(t_rotation)
            .fill(kit.c.text_accent.alpha(0.04))
            .border(1.5, kit.c.text_accent)
            .cursor(Cursor::Move)
            .role("button")
            .label("Video transform box")
            .focusable(true)
            .on_drag(move |s: &mut State, drag, _| match drag.phase {
                Phase::Down => s.editor_begin_segment_transform_drag(active_index),
                Phase::Move => s.editor_drag_segment_transform_move(
                    active_index,
                    drag.dx / picture_w,
                    drag.dy / picture_h,
                ),
                Phase::Up => {
                    if drag.cancelled() {
                        s.editor_cancel_drag();
                    } else {
                        s.editor_commit_drag();
                    }
                }
            });
        for (name, hx, hy, cursor) in [
            ("nw", -1.0_f32, -1.0_f32, Cursor::ResizeNwse),
            ("n", 0.0, -1.0, Cursor::ResizeNs),
            ("ne", 1.0, -1.0, Cursor::ResizeNesw),
            ("e", 1.0, 0.0, Cursor::ResizeEw),
            ("se", 1.0, 1.0, Cursor::ResizeNwse),
            ("s", 0.0, 1.0, Cursor::ResizeNs),
            ("sw", -1.0, 1.0, Cursor::ResizeNesw),
            ("w", -1.0, 0.0, Cursor::ResizeEw),
        ] {
            let px = if hx < 0.0 {
                -4.5
            } else if hx > 0.0 {
                box_w - 4.5
            } else {
                box_w / 2.0 - 4.5
            };
            let py = if hy < 0.0 {
                -4.5
            } else if hy > 0.0 {
                box_h - 4.5
            } else {
                box_h / 2.0 - 4.5
            };
            let handle = el()
                .key(format!("editor-video-transform-handle-{name}"))
                .absolute(px, py)
                .w(9.0)
                .h(9.0)
                .radius(2.0)
                .fill(Color::WHITE)
                .border(1.0, kit.c.text_accent)
                .cursor(cursor)
                .role("slider")
                .label(format!("Resize video {name}"))
                .focusable(true)
                .hover(kit.c.text_accent.alpha(0.35))
                .on_drag(move |s: &mut State, drag, _| match drag.phase {
                    Phase::Down => s.editor_begin_segment_transform_drag(active_index),
                    Phase::Move => s.editor_drag_segment_transform_scale(
                        active_index,
                        hx,
                        hy,
                        drag.dx,
                        drag.dy,
                        fit_w,
                        fit_h,
                        picture_w,
                        picture_h,
                    ),
                    Phase::Up => {
                        if drag.cancelled() {
                            s.editor_cancel_drag();
                        } else {
                            s.editor_commit_drag();
                        }
                    }
                });
            box_el = box_el.child(handle);
        }
        let rotate_radius = box_h / 2.0 + 26.0;
        box_el = box_el.child(
            el().key("editor-video-transform-rotate")
                .absolute(box_w / 2.0 - 5.0, -28.0)
                .w(10.0)
                .h(10.0)
                .radius(5.0)
                .fill(kit.c.text_accent)
                .border(1.0, Color::WHITE)
                .cursor(Cursor::Grab)
                .role("slider")
                .label("Rotate video")
                .focusable(true)
                .on_drag(move |s: &mut State, drag, _| match drag.phase {
                    Phase::Down => s.editor_begin_segment_transform_drag(active_index),
                    Phase::Move => s.editor_drag_segment_transform_rotate(
                        active_index,
                        drag.dx,
                        drag.dy,
                        rotate_radius,
                    ),
                    Phase::Up => {
                        if drag.cancelled() {
                            s.editor_cancel_drag();
                        } else {
                            s.editor_commit_drag();
                        }
                    }
                }),
        );
        picture = picture.child(box_el);
    }

    // Graphic overlays live on the picture under the text layers.
    for (index, graphic) in edits.graphics.iter().enumerate() {
        let selected = s.editor.selection == EditorSelection::Graphic(graphic.id.clone());
        if !graphic.active_at(playhead) && !selected {
            continue;
        }
        let w = (graphic.width * picture_w).max(8.0);
        let h = (graphic.height * picture_h).max(8.0);
        let left = (graphic.x * picture_w - w / 2.0).clamp(0.0, (picture_w - w).max(0.0));
        let top = (graphic.y * picture_h - h / 2.0).clamp(0.0, (picture_h - h).max(0.0));
        let opacity = graphic.opacity.clamp(0.0, 1.0);
        let drag_id = graphic.id.clone();
        let mut item = el()
            .key(format!("editor-preview-graphic-{}-{index}", graphic.id))
            .absolute(left, top)
            .w(w)
            .h(h)
            .cursor(Cursor::Pointer)
            .role("button")
            .label(format!("{} overlay", graphic.kind.label()))
            .focusable(true)
            .on_drag(move |s: &mut State, drag, _| match drag.phase {
                Phase::Down => s.editor_begin_graphic_preview_drag(&drag_id),
                Phase::Move => s.editor_drag_graphic_position(
                    &drag_id,
                    drag.dx / picture_w,
                    drag.dy / picture_h,
                ),
                Phase::Up => {
                    if drag.cancelled() {
                        s.editor_cancel_drag();
                    } else {
                        s.editor_commit_drag();
                    }
                }
            });
        match graphic.kind {
            GraphicKind::Shape => {
                let radius = match graphic.shape {
                    ShapeKind::Ellipse => w.min(h) / 2.0,
                    ShapeKind::Rectangle => (graphic.radius * w.min(h)).clamp(0.0, w.min(h) / 2.0),
                };
                item = item.radius(radius).fill(hex(&graphic.color).alpha(opacity));
            }
            GraphicKind::Sticker => {
                item = item.center().child(
                    text(graphic.sticker.as_str())
                        .font(TextStyle::new((h * 0.9).clamp(10.0, 260.0), 700.0))
                        .color(hex(&graphic.color).alpha(opacity)),
                );
            }
            GraphicKind::BlurBox => {
                item = item
                    .radius(4.0)
                    .fill(Color::WHITE.alpha(0.12))
                    .border(1.0, Color::WHITE.alpha(0.45))
                    .center()
                    .child(text("Blur box").font(TINY).color(Color::WHITE.alpha(0.8)));
            }
            GraphicKind::Image => {
                if let Some(pixels) = s.graphic_pixels.get(&graphic.id) {
                    item = item.child(
                        el().absolute(0.0, 0.0)
                            .w_full()
                            .h_full()
                            .pixels_fit(pixels, SurfaceFit::Fit)
                            .opacity(opacity),
                    );
                } else {
                    item = item
                        .radius(4.0)
                        .fill(Color::WHITE.alpha(0.12))
                        .center()
                        .child(text("Image").font(CAPTION).color(Color::WHITE.alpha(0.85)));
                }
            }
        }
        if selected {
            item = item.border(1.5, kit.c.text_accent);
            for (name, hx, hy, cursor) in [
                ("nw", -1.0_f32, -1.0_f32, Cursor::ResizeNwse),
                ("n", 0.0, -1.0, Cursor::ResizeNs),
                ("ne", 1.0, -1.0, Cursor::ResizeNesw),
                ("e", 1.0, 0.0, Cursor::ResizeEw),
                ("se", 1.0, 1.0, Cursor::ResizeNwse),
                ("s", 0.0, 1.0, Cursor::ResizeNs),
                ("sw", -1.0, 1.0, Cursor::ResizeNesw),
                ("w", -1.0, 0.0, Cursor::ResizeEw),
            ] {
                let px = if hx < 0.0 {
                    -4.0
                } else if hx > 0.0 {
                    w - 4.0
                } else {
                    w / 2.0 - 4.0
                };
                let py = if hy < 0.0 {
                    -4.0
                } else if hy > 0.0 {
                    h - 4.0
                } else {
                    h / 2.0 - 4.0
                };
                let handle_id = graphic.id.clone();
                let handle = el()
                    .key(format!("editor-graphic-handle-{}-{name}", graphic.id))
                    .absolute(px, py)
                    .w(8.0)
                    .h(8.0)
                    .radius(2.0)
                    .fill(Color::WHITE)
                    .border(1.0, kit.c.text_accent)
                    .cursor(cursor)
                    .role("slider")
                    .label(format!("Resize graphic {name}"))
                    .focusable(true)
                    .hover(kit.c.text_accent.alpha(0.35))
                    .on_drag(move |s: &mut State, drag, _| match drag.phase {
                        Phase::Down => s.editor_begin_graphic_preview_resize(&handle_id),
                        Phase::Move => s.editor_drag_graphic_resize(
                            &handle_id,
                            hx,
                            hy,
                            drag.dx / picture_w,
                            drag.dy / picture_h,
                            drag.press_mods().shift,
                        ),
                        Phase::Up => {
                            if drag.cancelled() {
                                s.editor_cancel_drag();
                            } else {
                                s.editor_commit_drag();
                            }
                        }
                    });
                item = item.child(handle);
            }
        }
        picture = picture.child(item);
    }

    // Text overlays live on the picture. The selected overlay stays visible even when the
    // playhead leaves its span so the inspector and drag handles keep working.
    for (index, overlay) in edits.texts.iter().enumerate() {
        let selected = s.editor.selection == EditorSelection::Text(overlay.id.clone());
        if !overlay.active_at(playhead) && !selected {
            continue;
        }
        let content = if overlay.text.is_empty() { " " } else { overlay.text.as_str() };
        let pose = overlay.pose_at(playhead);
        let px = (overlay.size * pose.scale * picture_h).max(7.0);
        let weight = overlay.weight.clamp(100, 900) as f32;
        let char_w = match overlay.font {
            TextFont::Mono => 0.64,
            TextFont::Serif => 0.62,
            TextFont::Sans => 0.66,
        } * if weight >= 650.0 { 1.08 } else { 1.0 };
        let longest = content.lines().map(|line| line.chars().count()).max().unwrap_or(1).max(1);
        let lines = content.lines().count().max(1);
        let est_w = ((longest as f32 * px * char_w) + 30.0).clamp(24.0, picture_w * 0.96);
        let est_h = ((lines as f32) * px * 1.32 + 16.0).clamp(22.0, picture_h * 0.96);
        let left = (pose.x * picture_w - est_w / 2.0).clamp(0.0, (picture_w - est_w).max(0.0));
        let top = (pose.y * picture_h - est_h / 2.0).clamp(0.0, (picture_h - est_h).max(0.0));
        let id = overlay.id.clone();
        let drag_id = id.clone();
        let mut item = el()
            .key(format!("editor-preview-text-{}-{index}", overlay.id))
            .absolute(left, top)
            .w(est_w)
            .h(est_h)
            .radius(4.0)
            .cursor(Cursor::Pointer)
            .role("button")
            .label(format!(
                "Text overlay {}",
                if content.trim().is_empty() { "Text" } else { content }
            ))
            .focusable(true)
            .on_drag(move |s: &mut State, drag, _| match drag.phase {
                Phase::Down => s.editor_begin_text_preview_drag(&drag_id),
                Phase::Move => {
                    s.editor_drag_text_position(&drag_id, drag.dx / picture_w, drag.dy / picture_h)
                }
                Phase::Up => {
                    if drag.cancelled() {
                        s.editor_cancel_drag();
                    } else {
                        s.editor_commit_drag();
                    }
                }
            })
            .center()
            .padding(4.0);
        if selected {
            item = item.border(1.5, kit.c.text_accent).fill(kit.c.text_accent.alpha(0.08));
        }
        let style = TextStyle::new(px, weight).family(family(overlay.font));
        item = item.child(
            text(content)
                .font(style)
                .color(hex(&overlay.color).alpha(pose.opacity.clamp(0.0, 1.0))),
        );
        if selected {
            for (name, hx, hy, cursor) in [
                ("tl", -1.0_f32, -1.0_f32, Cursor::ResizeNwse),
                ("top", 0.0, -1.0, Cursor::ResizeNs),
                ("tr", 1.0, -1.0, Cursor::ResizeNesw),
                ("right", 1.0, 0.0, Cursor::ResizeEw),
                ("br", 1.0, 1.0, Cursor::ResizeNwse),
                ("bottom", 0.0, 1.0, Cursor::ResizeNs),
                ("bl", -1.0, 1.0, Cursor::ResizeNesw),
                ("left", -1.0, 0.0, Cursor::ResizeEw),
            ] {
                let x = if hx < 0.0 {
                    -4.0
                } else if hx > 0.0 {
                    est_w - 4.0
                } else {
                    est_w / 2.0 - 4.0
                };
                let y = if hy < 0.0 {
                    -4.0
                } else if hy > 0.0 {
                    est_h - 4.0
                } else {
                    est_h / 2.0 - 4.0
                };
                let handle_id = id.clone();
                item = item.child(
                    el().key(format!("editor-text-handle-{}-{name}", overlay.id))
                        .absolute(x, y)
                        .w(8.0)
                        .h(8.0)
                        .radius(2.0)
                        .fill(Color::WHITE)
                        .border(1.0, kit.c.text_accent)
                        .cursor(cursor)
                        .role("slider")
                        .label(format!("Resize text {name}"))
                        .focusable(true)
                        .hover(kit.c.text_accent.alpha(0.35))
                        .on_drag(move |s: &mut State, drag, _| match drag.phase {
                            Phase::Down => s.editor_begin_text_preview_resize(&handle_id),
                            Phase::Move => s.editor_drag_text_resize(
                                &handle_id,
                                hx,
                                hy,
                                drag.dx / picture_w,
                                drag.dy / picture_h,
                                est_w / picture_w,
                                est_h / picture_h,
                            ),
                            Phase::Up => {
                                if drag.cancelled() {
                                    s.editor_cancel_drag();
                                } else {
                                    s.editor_commit_drag();
                                }
                            }
                        }),
                );
            }
        }
        picture = picture.child(item);
    }

    for (index, cue) in edits.captions.iter().enumerate() {
        if !cue.active_at(playhead) {
            continue;
        }
        let content = if cue.text.trim().is_empty() { "Caption" } else { cue.text.as_str() };
        let (size_frac, fg, bg, border, weight, margin_frac, left_aligned) =
            match edits.settings.caption_style {
                laqtah_contract::CaptionStyle::Classic => {
                    (0.052, Color::WHITE, Color::BLACK.alpha(0.58), 4.0, 650.0, 0.05, false)
                }
                laqtah_contract::CaptionStyle::Boxed => {
                    (0.050, Color::WHITE, Color::BLACK.alpha(0.86), 6.0, 650.0, 0.055, false)
                }
                laqtah_contract::CaptionStyle::Bold => {
                    (0.068, hex("#ffd166"), Color::TRANSPARENT, 4.0, 800.0, 0.055, false)
                }
                laqtah_contract::CaptionStyle::LowerThird => {
                    (0.045, Color::WHITE, Color::BLACK.alpha(0.68), 4.0, 600.0, 0.08, true)
                }
                laqtah_contract::CaptionStyle::Minimal => {
                    (0.042, Color::WHITE, Color::TRANSPARENT, 2.0, 500.0, 0.045, false)
                }
                laqtah_contract::CaptionStyle::Highlight => {
                    (0.056, hex("#14151a"), hex("#ffd166"), 4.0, 700.0, 0.055, false)
                }
            };
        let px = (picture_h * size_frac).max(9.0);
        let longest = content.lines().map(|line| line.chars().count()).max().unwrap_or(1).max(1);
        let lines = content.lines().count().max(1);
        let est_w = ((longest as f32 * px * 0.58) + px * 1.4).clamp(40.0, picture_w * 0.94);
        let est_h = ((lines as f32) * px * 1.3 + px * 0.8).clamp(20.0, picture_h * 0.4);
        let left = if left_aligned {
            (picture_w * 0.06).min((picture_w - est_w).max(0.0))
        } else {
            ((picture_w - est_w) / 2.0).max(0.0)
        };
        let top =
            (picture_h - est_h - picture_h * margin_frac).clamp(0.0, (picture_h - est_h).max(0.0));
        let select_id = cue.id.clone();
        let selected = s.editor.selection == EditorSelection::Caption(cue.id.clone());
        let mut item = el()
            .key(format!("editor-preview-caption-{}-{index}", cue.id))
            .absolute(left, top)
            .w(est_w)
            .h(est_h)
            .radius(border)
            .fill(bg)
            .cursor(Cursor::Pointer)
            .role("button")
            .label(format!("Caption {content}"))
            .focusable(true)
            .center()
            .padding(4.0)
            .on_press(move |s: &mut State| {
                s.editor_select(EditorSelection::Caption(select_id.clone()));
            })
            .child(text(content).font(TextStyle::new(px, weight)).color(fg));
        if selected {
            item = item.border(1.5, kit.c.text_accent);
        }
        picture = picture.child(item);
    }

    if let Some(guide) = s.editor.snap_x {
        let x = (guide.clamp(0.0, 1.0) * picture_w).clamp(0.0, picture_w);
        picture = picture.child(
            el().key("editor-preview-snap-x")
                .absolute(x - 0.5, 0.0)
                .w(1.0)
                .h_full()
                .fill(kit.c.text_accent.alpha(0.85))
                .inert()
                .a11y_hidden(),
        );
    }
    if let Some(guide) = s.editor.snap_y {
        let y = (guide.clamp(0.0, 1.0) * picture_h).clamp(0.0, picture_h);
        picture = picture.child(
            el().key("editor-preview-snap-y")
                .absolute(0.0, y - 0.5)
                .w_full()
                .h(1.0)
                .fill(kit.c.text_accent.alpha(0.85))
                .inert()
                .a11y_hidden(),
        );
    }

    if let Some((color, alpha)) = preview_dip(edits, playhead) {
        picture = picture.child(
            el().key("editor-preview-dip")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .radius(10.0)
                .fill(color.alpha(alpha))
                .inert()
                .a11y_hidden(),
        );
    }

    let transport = transport_row(t, kit, s, prepared, edits, playhead);
    col()
        .key("editor-stage-area")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .fill(t.bg)
        .center()
        .gap(8.0)
        .padding(14.0)
        .child(picture)
        .child(transport)
}

fn transport_row(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    _prepared: &PreparedClip,
    edits: &EditModel,
    playhead: f64,
) -> El {
    let ready = s.preview.is_some();
    let time = format!("{} / {}", timecode(playhead), timecode(edits.duration()));
    row()
        .key("editor-transport")
        .w_full()
        .h(TRANSPORT_H)
        .center_y()
        .justify_center()
        .gap(6.0)
        .child(
            IconButton::new(&ICON_STEP_BACK)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help("Back 1 second")
                .disabled(!ready)
                .on_press(|s: &mut State| s.editor_seek(s.playhead() - 1.0))
                .build(kit)
                .key("editor-step-back"),
        )
        .child(
            IconButton::new(if s.playing() { &ICON_PAUSE } else { &ICON_PLAY })
                .variant(IconButtonVariant::Contrast)
                .control_size(ControlSize::Regular)
                .help(if s.playing() { "Pause (Space)" } else { "Play (Space)" })
                .disabled(!ready)
                .on_press(State::toggle_play)
                .build(kit)
                .key("editor-play"),
        )
        .child(
            IconButton::new(&ICON_STEP_FORWARD)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .help("Forward 1 second")
                .disabled(!ready)
                .on_press(|s: &mut State| s.editor_seek(s.playhead() + 1.0))
                .build(kit)
                .key("editor-step-forward"),
        )
        .child(text(time).font(MONO).color(t.text).a11y_hidden())
}

// ── inspector ──────────────────────────────────────────────────────────────

fn field(t: &tok::Theme, label: &str, control: El) -> El {
    col().w_full().gap(4.0).child(text(label).font(CAPTION).color(t.text_secondary)).child(control)
}

fn inspector_slider_row(t: &tok::Theme, label: &str, value: impl Into<String>, control: El) -> El {
    let value = value.into();
    col()
        .w_full()
        .gap(5.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(text(label).font(CAPTION).color(t.text).grow(1.0).min_w(0.0).truncate())
                .child(text(value).font(TINY_MONO).color(t.text_secondary)),
        )
        .child(control)
}

/// Puts fade-in and fade-out side by side to keep the Audio inspector compact.
fn inspector_fade_pair(
    t: &tok::Theme,
    fade_in_value: impl Into<String>,
    fade_in: El,
    fade_out_value: impl Into<String>,
    fade_out: El,
) -> El {
    row()
        .w_full()
        .gap(10.0)
        .items_start()
        .child(col().grow(1.0).min_w(0.0).child(inspector_slider_row(
            t,
            "Fade in",
            fade_in_value,
            fade_in,
        )))
        .child(col().grow(1.0).min_w(0.0).child(inspector_slider_row(
            t,
            "Fade out",
            fade_out_value,
            fade_out,
        )))
}

fn inspector_switch_row(t: &tok::Theme, label: &str, hint: &str, control: El) -> El {
    row()
        .w_full()
        .gap(10.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(text(label).font(CAPTION).color(t.text).truncate())
                .child(text(hint).font(TINY).color(t.text_secondary).wrap()),
        )
        .child(control)
}

fn audio_track_mute_section(t: &tok::Theme, kit: &Kit, s: &State) -> Option<El> {
    let tracks = s.prepared.as_ref()?.tracks.as_slice();
    if tracks.is_empty() {
        return None;
    }
    let edits = s.edits.as_ref()?;
    let mut rows = col().w_full().gap(10.0);
    for (position, track) in tracks.iter().enumerate() {
        if position > 0 {
            rows = rows.child(el().w_full().h(1.0).fill(t.card_border).a11y_hidden());
        }
        let stream_index = track.stream_index;
        let edit = edits
            .tracks
            .iter()
            .find(|edit| edit.stream_index == stream_index)
            .cloned()
            .unwrap_or_else(|| laqtah_contract::TrackEdit::neutral(stream_index));
        let muted = edit.muted;
        let label = if track.label.trim().is_empty() {
            format!("Audio {}", position + 1)
        } else {
            track.label.clone()
        };
        let volume = if edit.volume.is_finite() { edit.volume.clamp(0.0, 2.0) } else { 1.0 };
        let volume_stream = stream_index;
        let mono_stream = stream_index;
        let clear_stream = stream_index;
        let mono_label = label.clone();
        let mut header = row().w_full().gap(6.0).center_y().child(
            text(label.clone())
                .font(CAPTION)
                .color(if muted { t.text_secondary } else { t.text })
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
        if muted {
            header = header.child(text("Muted").font(TINY).color(t.text_secondary));
        }
        header = header.child(
            row().gap(5.0).center_y().child(text("Mono").font(TINY).color(t.text_secondary)).child(
                Switch::new(edit.mono)
                    .standard()
                    .label(format!("Mono {mono_label}"))
                    .hide_label()
                    .on_toggle(move |s: &mut State| {
                        let current = s.edits.as_ref().is_some_and(|edits| {
                            edits
                                .tracks
                                .iter()
                                .any(|track| track.stream_index == mono_stream && track.mono)
                        });
                        s.editor_set_track_mono(mono_stream, !current);
                    })
                    .build(kit)
                    .key(format!("editor-track-mono-{stream_index}")),
            ),
        );
        let mut block = col()
            .w_full()
            .gap(6.0)
            .key(format!("editor-audio-track-{stream_index}"))
            .child(header)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .center_y()
                    .child(
                        IconButton::new(if muted { &ICON_MUTED } else { &ICON_AUDIO })
                            .variant(if muted {
                                IconButtonVariant::Neutral
                            } else {
                                IconButtonVariant::GhostMuted
                            })
                            .control_size(ControlSize::Small)
                            .help(if muted {
                                format!("Unmute {label}")
                            } else {
                                format!("Mute {label}")
                            })
                            .on_press(move |s: &mut State| {
                                s.editor_toggle_track_mute(volume_stream)
                            })
                            .build(kit)
                            .key(format!("editor-audio-toggle-{stream_index}")),
                    )
                    .child(
                        row()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(8.0)
                            .center_y()
                            .child(
                                Slider::new(
                                    format!("editor-track-volume-{stream_index}"),
                                    volume * 100.0,
                                )
                                .range(0.0..=200.0)
                                .step(1.0)
                                .label(format!("{label} volume"))
                                .hide_label()
                                .fill()
                                .on_change(move |s: &mut State, value, done| {
                                    s.editor_set_track_volume_live(
                                        volume_stream,
                                        value / 100.0,
                                        done,
                                    );
                                })
                                .build(kit),
                            )
                            .child(
                                text(format!("{:.0}%", volume * 100.0))
                                    .font(TINY_MONO)
                                    .color(t.text_secondary)
                                    .w(36.0)
                                    .justify_end(),
                            ),
                    ),
            );
        let key_count = edit.keyframes.len();
        if key_count > 0 {
            block = block.child(
                row()
                    .w_full()
                    .gap(6.0)
                    .center_y()
                    .child(
                        text(format!(
                            "Volume automation · {key_count} key{}",
                            if key_count == 1 { "" } else { "s" }
                        ))
                        .font(TINY)
                        .color(t.text_secondary)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                    )
                    .child(
                        Button::new("Clear")
                            .variant(ButtonVariant::Ghost)
                            .control_size(ControlSize::Small)
                            .on_press(move |s: &mut State| {
                                s.editor_clear_track_keyframes(clear_stream)
                            })
                            .build(kit)
                            .key(format!("editor-track-key-clear-{stream_index}")),
                    ),
            );
        }
        rows = rows.child(block);
    }
    Some(inspector_section(t, "Recorded tracks", rows))
}

fn inspector_body_width(s: &State) -> f32 {
    (s.editor_layout().1 - INSPECTOR_RAIL_W - 32.0).max(96.0)
}

fn inspector_card(t: &tok::Theme) -> El {
    col().w_full().gap(8.0).padding(12.0).radius(10.0).fill(t.bg).border(1.0, t.card_border)
}

fn inspector_summary_row(t: &tok::Theme, label: &str, value: impl Into<String>) -> El {
    let value = value.into();
    row()
        .w_full()
        .gap(10.0)
        .center_y()
        .child(text(label).font(TINY).color(t.text_secondary).grow(1.0))
        .child(text(value).font(TINY_MONO).color(t.text).truncate())
}

fn inspector_tabs_for(selection: &EditorSelection) -> Vec<InspectorTab> {
    match selection {
        EditorSelection::Segment(_) => vec![
            InspectorTab::General,
            InspectorTab::Transform,
            InspectorTab::Audio,
            InspectorTab::Playback,
        ],
        EditorSelection::AudioClip(_) => vec![InspectorTab::General, InspectorTab::Audio],
        EditorSelection::Text(_) => vec![
            InspectorTab::General,
            InspectorTab::Content,
            InspectorTab::Style,
            InspectorTab::Motion,
        ],
        EditorSelection::Graphic(_) => {
            vec![InspectorTab::General, InspectorTab::Transform, InspectorTab::Style]
        }
        EditorSelection::Caption(_) => {
            vec![InspectorTab::General, InspectorTab::Content, InspectorTab::Timing]
        }
        EditorSelection::Gap(_) => vec![InspectorTab::General],
        EditorSelection::None => Vec::new(),
    }
}

fn inspector_tab_icon(tab: InspectorTab) -> &'static Icon {
    match tab {
        InspectorTab::General => &ICON_INFO,
        InspectorTab::Content => &ICON_TEXT,
        InspectorTab::Style => &ICON_SLIDERS,
        InspectorTab::Transform => &ICON_GRAPHIC,
        InspectorTab::Audio => &ICON_AUDIO,
        InspectorTab::Playback => &ICON_PLAY,
        InspectorTab::Motion => &ICON_MOTION,
        InspectorTab::Timing => &ICON_CLOCK,
    }
}

fn inspector_tab_rail(
    t: &tok::Theme,
    kit: &Kit,
    tabs: &[InspectorTab],
    active: InspectorTab,
) -> El {
    let mut rail = col()
        .key("editor-inspector-tabs")
        .w(INSPECTOR_RAIL_W)
        .shrink_by(0.0)
        .h_full()
        .min_h(0.0)
        .py(10.0)
        .px(7.0)
        .gap(3.0)
        .role("tablist")
        .label("Inspector tabs")
        .fill(t.bg)
        .border_sides([0.0, 0.0, 0.0, 1.0], t.card_border);
    for &tab in tabs {
        let selected = tab == active;
        rail = rail.child(
            col()
                .key(format!("editor-inspector-tab-{}", tab.key()))
                .w_full()
                .h(62.0)
                .shrink_by(0.0)
                .radius(10.0)
                .center()
                .gap(1.0)
                .cursor(Cursor::Pointer)
                .role("tab")
                .label(tab.label())
                .checked(selected)
                .focusable(true)
                .fill(if selected { kit.c.text_accent.alpha(0.14) } else { Color::TRANSPARENT })
                .hover(t.hover)
                .on_press(move |s: &mut State| s.editor_set_inspector_tab(tab))
                .child(rune::icon(inspector_tab_icon(tab), 27.0).color(if selected {
                    kit.c.text_accent
                } else {
                    t.text_secondary
                }))
                .child(
                    text(tab.label())
                        .font(TextStyle::new(8.5, if selected { 650.0 } else { 500.0 }))
                        .color(if selected { kit.c.text_accent } else { t.text_secondary }),
                ),
        );
    }
    rail
}

fn inspector(t: &tok::Theme, kit: &Kit, s: &State) -> El {
    let inspector_w = s.editor_layout().1;
    let selection = s.editor.selection.clone();
    let (glyph, title, subtitle): (&Icon, String, String) = match &selection {
        EditorSelection::Text(_) => (&ICON_TEXT, "Text".into(), "Overlay".into()),
        EditorSelection::Graphic(id) => (
            &ICON_GRAPHIC,
            s.edits
                .as_ref()
                .and_then(|edits| edits.graphics.iter().find(|item| item.id == *id))
                .map_or("Graphic".into(), |item| item.kind.label().into()),
            "Graphic overlay".into(),
        ),
        EditorSelection::Caption(_) => (&ICON_CAPTION, "Caption".into(), "Caption cue".into()),
        EditorSelection::AudioClip(id) => {
            let label = s
                .edits
                .as_ref()
                .and_then(|edits| edits.audio_clips.iter().find(|clip| &clip.id == id))
                .map(|clip| audio_track_label(s, clip.source, clip.stream_index))
                .unwrap_or_else(|| "Audio clip".into());
            (&ICON_AUDIO, label, "Audio clip".into())
        }
        EditorSelection::Gap(index) => {
            let gap = s
                .edits
                .as_ref()
                .and_then(|edits| edits.segments.get(*index))
                .map_or(0.0, |span| span.gap_before);
            (&ICON_FILM, "Empty space".into(), format!("Black screen · {}", timecode(gap)))
        }
        EditorSelection::Segment(index) => {
            let kept = s.edits.as_ref().map_or(0, |edits| edits.spans().len());
            (
                &ICON_FILM,
                format!("Segment {}", index + 1),
                if kept == 1 { "1 kept span".into() } else { format!("of {kept} kept spans") },
            )
        }
        EditorSelection::None => return col(),
    };
    let tabs = inspector_tabs_for(&selection);
    let active_tab = if tabs.contains(&s.editor.inspector_tab) {
        s.editor.inspector_tab
    } else {
        InspectorTab::General
    };
    let content_key = match &selection {
        EditorSelection::Text(_) => "editor-text-inspector-body",
        EditorSelection::Graphic(_) => "editor-graphic-inspector-body",
        EditorSelection::Caption(_) => "editor-caption-inspector-body",
        EditorSelection::AudioClip(_) => "editor-audio-inspector-body",
        EditorSelection::Gap(_) => "editor-gap-inspector-body",
        EditorSelection::Segment(_) => "editor-segment-inspector-body",
        EditorSelection::None => "editor-empty-inspector-body",
    };
    let content = match &selection {
        EditorSelection::Text(id) => text_inspector(t, kit, s, id, active_tab),
        EditorSelection::Graphic(id) => graphic_inspector(t, kit, s, id, active_tab),
        EditorSelection::Caption(id) => caption_inspector(t, kit, s, id, active_tab),
        EditorSelection::AudioClip(id) => audio_clip_inspector(t, kit, s, id, active_tab),
        EditorSelection::Gap(index) => gap_inspector(t, kit, s, *index),
        EditorSelection::Segment(index) => segment_inspector(t, kit, s, *index, active_tab),
        EditorSelection::None => col(),
    };
    let main = col()
        .key("editor-inspector-main")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .fill(t.card)
        .child(
            row()
                .key("editor-inspector-header")
                .w_full()
                .gap(10.0)
                .center_y()
                .px(16.0)
                .py(12.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], t.card_border)
                .child(
                    el().size(26.0, 26.0)
                        .radius(8.0)
                        .fill(kit.c.text_accent.alpha(0.14))
                        .center()
                        .child(rune::icon(glyph, 14.0).color(kit.c.text_accent)),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(text(title).font(TITLE).color(t.text).truncate())
                        .child(text(subtitle).font(TINY).color(t.text_secondary).truncate()),
                )
                .child(
                    IconButton::new(&ICON_CLOSE)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .help("Close inspector (Esc)")
                        .on_press(State::editor_clear_selection)
                        .build(kit)
                        .key("editor-inspector-close"),
                ),
        )
        .child(
            col()
                .key("editor-inspector-body")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .px(16.0)
                .pt(4.0)
                .pb(16.0)
                .gap(0.0)
                .role("tabpanel")
                .label("Inspector content")
                .scroll(ScrollSpec { stick_bottom: false })
                .child(col().key(content_key).w_full().child(content)),
        );
    row()
        .key("editor-inspector")
        .w(inspector_w)
        .shrink_by(0.0)
        .h_full()
        .min_h(0.0)
        .fill(t.card)
        .child(main)
        .child(inspector_tab_rail(t, kit, &tabs, active_tab))
}

fn text_inspector(t: &tok::Theme, kit: &Kit, s: &State, id: &str, active: InspectorTab) -> El {
    let Some(overlay) =
        s.edits.as_ref().and_then(|edits| edits.texts.iter().find(|text| text.id == id)).cloned()
    else {
        return col();
    };
    let body_w = inspector_body_width(s);
    let font_id = id.to_string();
    let size_id = id.to_string();
    let weight_id = id.to_string();
    let colour_id = id.to_string();
    let opacity_id = id.to_string();
    let outline_id = id.to_string();
    let keyframe_add_id = id.to_string();
    let keyframe_clear_id = id.to_string();
    let font_current = match overlay.font {
        TextFont::Sans => 0,
        TextFont::Serif => 1,
        TextFont::Mono => 2,
    };
    let size_px = (overlay.size * 1080.0).round();
    let mut swatches = row().w_full().gap(7.0).center_y();
    for (index, colour) in TEXT_SWATCHES.iter().enumerate() {
        let active = overlay.color.eq_ignore_ascii_case(colour);
        let choose_id = colour_id.clone();
        let colour_str = colour.to_string();
        let mut swatch = el()
            .key(format!("editor-text-swatch-{index}"))
            .size(19.0, 19.0)
            .radius(9.5)
            .fill(hex(colour))
            .role("button")
            .label(format!("Text colour {colour}"))
            .focusable(true)
            .cursor(Cursor::Pointer)
            .border(
                if active { 2.0 } else { 1.0 },
                if active { kit.c.text_accent } else { t.card_border },
            )
            .on_press(move |s: &mut State| {
                s.editor_edit_text(&choose_id, |text| text.color = colour_str.clone());
            });
        if active {
            swatch = swatch.shadow(0.0, 0.0, kit.c.text_accent);
        }
        swatches = swatches.child(swatch);
    }
    let opacity_value = overlay.opacity.clamp(0.0, 1.0);
    let outline = overlay.outline;
    let preview =
        overlay.text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("Empty text");
    let keyframe_count = overlay.keyframes.len();

    let mut summary = inspector_card(t)
        .child(text(preview).font(TextStyle::new(12.5, 600.0)).color(t.text).truncate())
        .child(el().w_full().h(1.0).fill(t.card_border))
        .child(inspector_summary_row(t, "Layer", (u32::from(overlay.layer) + 1).to_string()))
        .child(inspector_summary_row(
            t,
            "Timeline",
            format!("{} – {}", timecode(overlay.start), timecode(overlay.end)),
        ))
        .child(inspector_summary_row(t, "Length", timecode(overlay.end - overlay.start)));
    if keyframe_count > 0 {
        summary = summary.child(el().w_full().h(1.0).fill(t.card_border)).child(
            row().w_full().gap(5.0).child(summary_badge(
                format!("{keyframe_count} keyframe{}", if keyframe_count == 1 { "" } else { "s" }),
                kit.c.text_accent.alpha(0.16),
                t.text,
            )),
        );
    }

    let content_section = inspector_section(
        t,
        "Content",
        field(
            t,
            "Text",
            TextInput::new(&s.editor.text_edit)
                .width(Some(body_w))
                .placeholder("Overlay text")
                .on_edit(|s: &mut State| &mut s.editor.text_edit)
                .on_change(|s: &mut State, _| s.editor_type_text_buffer())
                .on_blur(|s: &mut State, _| s.commit_live_edit())
                .on_submit(|s: &mut State, _| s.commit_live_edit())
                .build(kit)
                .key("editor-text-content"),
        ),
    );
    let style_section = inspector_section(
        t,
        "Style",
        col()
            .w_full()
            .gap(10.0)
            .child(field(
                t,
                "Font",
                SegmentedControl::new(&["Sans", "Serif", "Mono"], Some(font_current))
                    .label("Text font")
                    .width(Some(body_w))
                    .on_pick(move |s: &mut State, index, _| {
                        let font = match index {
                            1 => TextFont::Serif,
                            2 => TextFont::Mono,
                            _ => TextFont::Sans,
                        };
                        s.editor_edit_text(&font_id, |text| text.font = font);
                    })
                    .build(kit)
                    .key("editor-text-font"),
            ))
            .child(inspector_slider_row(
                t,
                "Size",
                format!("{size_px:.0} px"),
                Slider::new("editor-text-size", size_px)
                    .range(14.0..=140.0)
                    .step(1.0)
                    .label("Text size")
                    .hide_label()
                    .fill()
                    .on_change(move |s: &mut State, value, done| {
                        let size = (f64::from(value) / 1080.0).clamp(0.005, 0.5) as f32;
                        s.editor_edit_text_live(&size_id, |text| text.size = size, done);
                    })
                    .build(kit),
            ))
            .child(field(
                t,
                "Weight",
                SegmentedControl::new(
                    &["Regular", "Bold"],
                    Some(if overlay.weight >= 650 { 1 } else { 0 }),
                )
                .label("Text weight")
                .width(Some(body_w))
                .on_pick(move |s: &mut State, index, _| {
                    let weight = if index == 1 { 700 } else { 500 };
                    s.editor_edit_text(&weight_id, |text| text.weight = weight);
                })
                .build(kit)
                .key("editor-text-weight"),
            ))
            .child(field(t, "Colour", swatches))
            .child(inspector_slider_row(
                t,
                "Opacity",
                format!("{:.0}%", opacity_value * 100.0),
                Slider::new("editor-text-opacity", opacity_value)
                    .range(0.1..=1.0)
                    .step(0.05)
                    .label("Text opacity")
                    .hide_label()
                    .fill()
                    .on_change(move |s: &mut State, value, done| {
                        let opacity = value.clamp(0.1, 1.0);
                        s.editor_edit_text_live(&opacity_id, |text| text.opacity = opacity, done);
                    })
                    .build(kit),
            ))
            .child(inspector_switch_row(
                t,
                "Outline",
                "Add a dark outline for readability",
                Switch::new(outline)
                    .standard()
                    .label("Text outline")
                    .hide_label()
                    .on_toggle(move |s: &mut State| {
                        let current = s
                            .edits
                            .as_ref()
                            .and_then(|edits| edits.texts.iter().find(|text| text.id == outline_id))
                            .is_some_and(|text| text.outline);
                        let id = outline_id.clone();
                        s.editor_edit_text(&id, |text| text.outline = !current);
                    })
                    .build(kit)
                    .key("editor-text-outline"),
            )),
    );
    let position_section = inspector_section(
        t,
        "Position",
        col()
            .w_full()
            .gap(4.0)
            .child(
                text(format!("X {:.0}% · Y {:.0}%", overlay.x * 100.0, overlay.y * 100.0))
                    .font(CAPTION)
                    .color(t.text),
            )
            .child(
                text("Drag the text on the preview or nudge it with the arrow keys. Press 0 to reset its position.")
                    .font(TINY)
                    .color(t.text_secondary)
                    .wrap(),
            ),
    );
    let motion_section = inspector_section(
        t,
        "Motion",
        col()
            .w_full()
            .gap(10.0)
            .child(
                text(format!(
                    "{} keyframe{}",
                    keyframe_count,
                    if keyframe_count == 1 { "" } else { "s" }
                ))
                .font(CAPTION)
                .color(t.text),
            )
            .child(
                text("With keys, drag the text on the preview at another playhead time to shape its motion path.")
                    .font(TINY)
                    .color(t.text_secondary)
                    .wrap(),
            )
            .child(
                Button::new("Add keyframe")
                    .icon(&ICON_PLUS)
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .help("Add or update a motion key at the playhead")
                    .on_press(move |s: &mut State| s.editor_add_text_keyframe(&keyframe_add_id))
                    .build(kit)
                    .key("editor-text-keyframe-add")
                    .w_full(),
            )
            .child(
                Button::new("Clear keyframes")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .disabled(keyframe_count == 0)
                    .on_press(move |s: &mut State| {
                        s.editor_clear_text_keyframes(&keyframe_clear_id)
                    })
                    .build(kit)
                    .key("editor-text-keyframe-clear")
                    .w_full(),
            ),
    );
    let delete_id = id.to_string();
    let general = col().w_full().gap(12.0).child(summary).child(
        Button::new("Delete text")
            .icon(&ICON_TRASH)
            .variant(ButtonVariant::Danger)
            .control_size(ControlSize::Small)
            .on_press(move |s: &mut State| s.editor_delete_text(&delete_id))
            .build(kit)
            .key("editor-text-delete")
            .w_full(),
    );
    let body = match active {
        InspectorTab::Content => content_section,
        InspectorTab::Style => style_section,
        InspectorTab::Motion => {
            col().w_full().gap(12.0).child(position_section).child(motion_section)
        }
        _ => general,
    };
    col().w_full().gap(12.0).child(body)
}

fn graphic_inspector(t: &tok::Theme, kit: &Kit, s: &State, id: &str, active: InspectorTab) -> El {
    let Some(graphic) = s
        .edits
        .as_ref()
        .and_then(|edits| edits.graphics.iter().find(|item| item.id == id))
        .cloned()
    else {
        return col();
    };
    let body_w = inspector_body_width(s);
    let opacity_id = id.to_string();
    let x_id = id.to_string();
    let y_id = id.to_string();
    let width_id = id.to_string();
    let height_id = id.to_string();
    let delete_id = id.to_string();
    let replace_image_id = id.to_string();
    let summary = inspector_card(t)
        .child(
            text(graphic.kind.label()).font(TextStyle::new(12.5, 600.0)).color(t.text).truncate(),
        )
        .child(el().w_full().h(1.0).fill(t.card_border))
        .child(inspector_summary_row(t, "Layer", (u32::from(graphic.layer) + 1).to_string()))
        .child(inspector_summary_row(
            t,
            "Timeline",
            format!("{} – {}", timecode(graphic.start), timecode(graphic.end)),
        ))
        .child(inspector_summary_row(t, "Length", timecode(graphic.end - graphic.start)))
        .child(el().w_full().h(1.0).fill(t.card_border))
        .child(
            text("Drag on the preview or timeline to move and trim.")
                .font(TINY)
                .color(t.text_secondary)
                .wrap(),
        );

    let mut transform = col()
        .w_full()
        .gap(10.0)
        .child(inspector_slider_row(
            t,
            "Width",
            format!("{:.0}%", graphic.width * 100.0),
            Slider::new("editor-graphic-width", graphic.width)
                .range(0.05..=1.0)
                .step(0.01)
                .label("Graphic width")
                .hide_label()
                .fill()
                .on_change(move |s: &mut State, value, done| {
                    let id = width_id.clone();
                    s.editor_edit_graphic_live(&id, move |item| item.width = value, done);
                })
                .build(kit),
        ))
        .child(inspector_slider_row(
            t,
            "Height",
            format!("{:.0}%", graphic.height * 100.0),
            Slider::new("editor-graphic-height", graphic.height)
                .range(0.05..=1.0)
                .step(0.01)
                .label("Graphic height")
                .hide_label()
                .fill()
                .on_change(move |s: &mut State, value, done| {
                    let id = height_id.clone();
                    s.editor_edit_graphic_live(&id, move |item| item.height = value, done);
                })
                .build(kit),
        ))
        .child(inspector_slider_row(
            t,
            "Horizontal position",
            format!("{:.0}%", graphic.x * 100.0),
            Slider::new("editor-graphic-x", graphic.x)
                .range(0.0..=1.0)
                .step(0.01)
                .label("Graphic horizontal position")
                .hide_label()
                .fill()
                .on_change(move |s: &mut State, value, done| {
                    let id = x_id.clone();
                    s.editor_edit_graphic_live(&id, move |item| item.x = value, done);
                })
                .build(kit),
        ))
        .child(inspector_slider_row(
            t,
            "Vertical position",
            format!("{:.0}%", graphic.y * 100.0),
            Slider::new("editor-graphic-y", graphic.y)
                .range(0.0..=1.0)
                .step(0.01)
                .label("Graphic vertical position")
                .hide_label()
                .fill()
                .on_change(move |s: &mut State, value, done| {
                    let id = y_id.clone();
                    s.editor_edit_graphic_live(&id, move |item| item.y = value, done);
                })
                .build(kit),
        ));
    if graphic.kind != GraphicKind::BlurBox {
        transform = transform.child(inspector_slider_row(
            t,
            "Opacity",
            format!("{:.0}%", graphic.opacity * 100.0),
            Slider::new("editor-graphic-opacity", graphic.opacity)
                .range(0.0..=1.0)
                .step(0.05)
                .label("Graphic opacity")
                .hide_label()
                .fill()
                .on_change(move |s: &mut State, value, done| {
                    let id = opacity_id.clone();
                    s.editor_edit_graphic_live(&id, move |item| item.opacity = value, done);
                })
                .build(kit),
        ));
    }
    let transform_section = inspector_section(t, "Transform", transform);

    let (appearance_title, appearance_body) = match graphic.kind {
        GraphicKind::Shape => {
            let shape_id = id.to_string();
            let shape_index = if graphic.shape == ShapeKind::Ellipse { 1 } else { 0 };
            let mut body = col().w_full().gap(10.0).child(field(
                t,
                "Shape kind",
                SegmentedControl::new(&["Rectangle", "Ellipse"], Some(shape_index))
                    .label("Shape kind")
                    .width(Some(body_w))
                    .on_pick(move |s: &mut State, index, _| {
                        let shape = ShapeKind::ALL.get(index).copied().unwrap_or_default();
                        s.editor_edit_graphic(&shape_id, move |item| item.shape = shape);
                    })
                    .build(kit)
                    .key("editor-graphic-shape"),
            ));
            if graphic.shape == ShapeKind::Rectangle {
                let radius_id = id.to_string();
                body = body.child(inspector_slider_row(
                    t,
                    "Corner radius",
                    format!("{:.0}%", graphic.radius * 100.0),
                    Slider::new("editor-graphic-radius", graphic.radius)
                        .range(0.0..=0.5)
                        .step(0.01)
                        .label("Corner radius")
                        .hide_label()
                        .fill()
                        .on_change(move |s: &mut State, value, done| {
                            let id = radius_id.clone();
                            s.editor_edit_graphic_live(&id, move |item| item.radius = value, done);
                        })
                        .build(kit),
                ));
            }
            body = body.child(field(
                t,
                "Colour",
                graphic_swatches(t, kit, id, &graphic.color, "editor-graphic-colour"),
            ));
            ("Shape", body)
        }
        GraphicKind::Sticker => {
            let body = col()
                .w_full()
                .gap(10.0)
                .child(field(
                    t,
                    "Sticker",
                    sticker_picker(kit, id, &graphic.sticker, "editor-graphic-symbol"),
                ))
                .child(field(
                    t,
                    "Colour",
                    graphic_swatches(t, kit, id, &graphic.color, "editor-graphic-colour"),
                ));
            ("Sticker", body)
        }
        GraphicKind::BlurBox => {
            let blur_id = id.to_string();
            let body = inspector_slider_row(
                t,
                "Blur strength",
                format!("{:.0} px", graphic.blur),
                Slider::new("editor-graphic-blur", graphic.blur)
                    .range(2.0..=60.0)
                    .step(1.0)
                    .label("Blur strength")
                    .hide_label()
                    .fill()
                    .on_change(move |s: &mut State, value, done| {
                        let id = blur_id.clone();
                        s.editor_edit_graphic_live(&id, move |item| item.blur = value, done);
                    })
                    .build(kit),
            );
            ("Blur", body)
        }
        GraphicKind::Image => {
            let file = graphic.path.rsplit(['/', '\\']).next().unwrap_or(&graphic.path);
            let body = col()
                .w_full()
                .gap(10.0)
                .child(
                    col()
                        .w_full()
                        .gap(4.0)
                        .child(text("Image file").font(CAPTION).color(t.text_secondary))
                        .child(text(file).font(CAPTION).color(t.text).wrap()),
                )
                .child(
                    Button::new("Replace image…")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut State, tx: &mut rune::Tx| {
                            s.editor_replace_graphic_image(&replace_image_id, tx)
                        })
                        .build(kit)
                        .key("editor-graphic-replace-image")
                        .w_full(),
                );
            ("Image", body)
        }
    };
    let appearance_section = inspector_section(t, appearance_title, appearance_body);
    let general = col().w_full().gap(12.0).child(summary).child(
        Button::new("Delete graphic")
            .icon(&ICON_TRASH)
            .variant(ButtonVariant::Danger)
            .control_size(ControlSize::Small)
            .on_press(move |s: &mut State| s.editor_delete_graphic(&delete_id))
            .build(kit)
            .key("editor-graphic-delete")
            .w_full(),
    );

    let body = match active {
        InspectorTab::Transform => transform_section,
        InspectorTab::Style => appearance_section,
        _ => general,
    };
    col().w_full().gap(12.0).child(body)
}

fn graphic_swatches(t: &tok::Theme, kit: &Kit, id: &str, active: &str, key_prefix: &str) -> El {
    let mut swatches = row().w_full().gap(7.0).center_y();
    for (index, colour) in GRAPHIC_SWATCHES.iter().enumerate() {
        let active_swatch = active.eq_ignore_ascii_case(colour);
        let choose_id = id.to_string();
        let colour_str = colour.to_string();
        let mut swatch = el()
            .key(format!("{key_prefix}-{index}"))
            .size(19.0, 19.0)
            .radius(9.5)
            .fill(hex(colour))
            .role("button")
            .label(format!("Graphic colour {colour}"))
            .focusable(true)
            .cursor(Cursor::Pointer)
            .border(
                if active_swatch { 2.0 } else { 1.0 },
                if active_swatch { kit.c.text_accent } else { t.card_border },
            )
            .on_press(move |s: &mut State| {
                s.editor_edit_graphic(&choose_id, |item| item.color = colour_str.clone());
            });
        if active_swatch {
            swatch = swatch.shadow(0.0, 0.0, kit.c.text_accent);
        }
        swatches = swatches.child(swatch);
    }
    swatches
}

fn sticker_picker(kit: &Kit, id: &str, active: &str, key_prefix: &str) -> El {
    let mut rows = col().w_full().gap(4.0);
    for (row_index, chunk) in STICKERS.chunks(4).enumerate() {
        let mut row_el = row().w_full().gap(4.0);
        for (offset, symbol) in chunk.iter().enumerate() {
            let index = row_index * 4 + offset;
            let choose_id = id.to_string();
            let symbol_str = (*symbol).to_string();
            row_el = row_el.child(
                Button::new(*symbol)
                    .variant(if *symbol == active {
                        ButtonVariant::Contrast
                    } else {
                        ButtonVariant::Ghost
                    })
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut State| {
                        s.editor_edit_graphic(&choose_id, |item| item.sticker = symbol_str.clone());
                    })
                    .build(kit)
                    .key(format!("{key_prefix}-{index}")),
            );
        }
        rows = rows.child(row_el);
    }
    rows
}

fn caption_inspector(t: &tok::Theme, kit: &Kit, s: &State, id: &str, active: InspectorTab) -> El {
    let Some(cue) =
        s.edits.as_ref().and_then(|edits| edits.captions.iter().find(|cue| cue.id == id)).cloned()
    else {
        return col();
    };
    let body_w = inspector_body_width(s);
    let total = s.editor_duration().max(0.1);
    let start_id = id.to_string();
    let end_id = id.to_string();
    let delete_id = id.to_string();
    let preview =
        cue.text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("Empty caption");
    let summary = inspector_card(t)
        .child(text(preview).font(TextStyle::new(12.5, 600.0)).color(t.text).truncate())
        .child(el().w_full().h(1.0).fill(t.card_border))
        .child(inspector_summary_row(t, "Layer", (u32::from(cue.layer) + 1).to_string()))
        .child(inspector_summary_row(
            t,
            "Timeline",
            format!("{} – {}", timecode(cue.start), timecode(cue.end)),
        ))
        .child(inspector_summary_row(t, "Length", timecode(cue.end - cue.start)));
    let content_section = inspector_section(
        t,
        "Content",
        field(
            t,
            "Caption text",
            TextInput::new(&s.editor.caption_edit)
                .width(Some(body_w))
                .placeholder("Caption text")
                .on_edit(|s: &mut State| &mut s.editor.caption_edit)
                .on_change(|s: &mut State, _| s.editor_type_caption_buffer())
                .on_blur(|s: &mut State, _| s.commit_live_edit())
                .on_submit(|s: &mut State, _| s.commit_live_edit())
                .build(kit)
                .key("editor-caption-content"),
        ),
    );
    let timing_section = inspector_section(
        t,
        "Timing",
        col()
            .w_full()
            .gap(10.0)
            .child(inspector_slider_row(
                t,
                "Start",
                timecode(cue.start),
                Slider::new("editor-caption-start", cue.start as f32)
                    .range(0.0..=total as f32)
                    .step(0.05)
                    .label("Caption start")
                    .hide_label()
                    .fill()
                    .on_change(move |s: &mut State, value, done| {
                        let id = start_id.clone();
                        let value = f64::from(value);
                        s.editor_edit_caption_live(
                            &id,
                            move |cue| {
                                cue.start = value.min((cue.end - 0.1).max(0.0)).max(0.0);
                            },
                            done,
                        );
                    })
                    .build(kit),
            ))
            .child(inspector_slider_row(
                t,
                "End",
                timecode(cue.end),
                Slider::new("editor-caption-end", cue.end as f32)
                    .range(0.0..=total as f32)
                    .step(0.05)
                    .label("Caption end")
                    .hide_label()
                    .fill()
                    .on_change(move |s: &mut State, value, done| {
                        let id = end_id.clone();
                        let value = f64::from(value);
                        s.editor_edit_caption_live(
                            &id,
                            move |cue| {
                                cue.end = value.max(cue.start + 0.1).min(total);
                            },
                            done,
                        );
                    })
                    .build(kit),
            ))
            .child(
                text("Captions appear at the bottom of the picture on export. Drag the cue on the timeline to retime it, or import and export .srt files from the Captions tab.")
                    .font(TINY)
                    .color(t.text_secondary)
                    .wrap(),
            ),
    );
    let general = col().w_full().gap(12.0).child(summary).child(
        Button::new("Delete caption")
            .icon(&ICON_TRASH)
            .variant(ButtonVariant::Danger)
            .control_size(ControlSize::Small)
            .on_press(move |s: &mut State| s.editor_delete_caption(&delete_id))
            .build(kit)
            .key("editor-caption-delete")
            .w_full(),
    );
    let body = match active {
        InspectorTab::Content => content_section,
        InspectorTab::Timing => timing_section,
        _ => general,
    };
    col().w_full().gap(12.0).child(body)
}

fn audio_clip_inspector(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    id: &str,
    active: InspectorTab,
) -> El {
    let Some(clip) = s
        .edits
        .as_ref()
        .and_then(|edits| edits.audio_clips.iter().find(|clip| clip.id == id))
        .cloned()
    else {
        return col();
    };
    let muted = clip.source == 0
        && s.edits.as_ref().is_some_and(|edits| {
            edits.tracks.iter().any(|track| track.stream_index == clip.stream_index && track.muted)
        });
    let ripple_id = id.to_string();
    let volume_id = id.to_string();
    let fade_in_id = id.to_string();
    let fade_out_id = id.to_string();
    let length = clip.duration();
    let mut summary = inspector_card(t)
        .gap(8.0)
        .child(inspector_summary_row(
            t,
            "Timeline",
            format!("{} – {}", timecode(clip.start), timecode(clip.end)),
        ))
        .child(inspector_summary_row(t, "Length", timecode(length)))
        .child(inspector_summary_row(
            t,
            "Source",
            format!("{} – {}", timecode(clip.source_start), timecode(clip.source_end)),
        ))
        .child(inspector_summary_row(
            t,
            "Speed",
            format!("{:.2}×{}", clip.speed, if clip.reverse { " · Reverse" } else { "" }),
        ));
    if muted {
        summary = summary.child(el().w_full().h(1.0).fill(t.card_border)).child(
            text("Muted — this clip stays visible but plays silent.")
                .font(TINY)
                .color(t.text_secondary)
                .wrap(),
        );
    }
    let mut audio_body = col()
        .w_full()
        .gap(10.0)
        .child(inspector_slider_row(
            t,
            "Volume",
            format!("{:.0}%", clip.volume * 100.0),
            Slider::new("editor-audio-volume", clip.volume)
                .range(0.0..=2.0)
                .step(0.01)
                .label("Audio clip volume")
                .hide_label()
                .fill()
                .on_change(move |s: &mut State, value, done| {
                    let id = volume_id.clone();
                    s.editor_set_audio_clip_volume_live(&id, value, done);
                })
                .build(kit),
        ))
        .child(inspector_fade_pair(
            t,
            format!("{:.1} s", clip.fade_in),
            Slider::new("editor-audio-fade-in", clip.fade_in)
                .range(0.0..=10.0)
                .step(0.1)
                .label("Audio clip fade in")
                .hide_label()
                .fill()
                .on_change(move |s: &mut State, value, done| {
                    let id = fade_in_id.clone();
                    s.editor_set_audio_clip_fade_in_live(&id, f64::from(value), done);
                })
                .build(kit),
            format!("{:.1} s", clip.fade_out),
            Slider::new("editor-audio-fade-out", clip.fade_out)
                .range(0.0..=10.0)
                .step(0.1)
                .label("Audio clip fade out")
                .hide_label()
                .fill()
                .on_change(move |s: &mut State, value, done| {
                    let id = fade_out_id.clone();
                    s.editor_set_audio_clip_fade_out_live(&id, f64::from(value), done);
                })
                .build(kit),
        ));
    if clip.source == 0
        && let Some(tracks) = audio_track_mute_section(t, kit, s)
    {
        audio_body = audio_body.child(el().w_full().h(1.0).fill(t.card_border)).child(tracks);
    }
    audio_body = audio_body.child(
        Button::new("Relink audio")
            .icon(&ICON_LINK)
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Small)
            .help("Return audio tracks to linked video mode")
            .on_press(|s: &mut State| s.editor_relink_audio())
            .build(kit)
            .key("editor-audio-relink")
            .w_full(),
    );
    let audio_section = inspector_section(t, "Audio", audio_body);
    let delete_id = id.to_string();
    let general = col().w_full().gap(12.0).child(summary).child(
        col()
            .w_full()
            .gap(8.0)
            .child(
                Button::new("Ripple delete")
                    .icon(&ICON_TRASH)
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .help("Delete this audio clip and close the gap on this track")
                    .on_press(move |s: &mut State| s.editor_ripple_delete_audio_clip(&ripple_id))
                    .build(kit)
                    .key("editor-audio-ripple-delete")
                    .w_full(),
            )
            .child(
                Button::new("Delete audio clip")
                    .icon(&ICON_TRASH)
                    .variant(ButtonVariant::Danger)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut State| s.editor_delete_audio_clip(&delete_id))
                    .build(kit)
                    .key("editor-audio-delete")
                    .w_full(),
            ),
    );
    let body = match active {
        InspectorTab::Audio => audio_section,
        _ => general,
    };
    col().w_full().gap(12.0).child(body)
}

fn gap_inspector(t: &tok::Theme, kit: &Kit, s: &State, index: usize) -> El {
    let Some(edits) = &s.edits else { return col() };
    let Some(span) = edits.segments.get(index) else { return col() };
    let gap = span.gap_before.max(0.0);
    let start: f64 =
        edits.segments[..index].iter().map(|item| item.gap_before.max(0.0) + item.length()).sum();
    let end = start + gap;
    let summary = inspector_card(t)
        .child(text("Empty space").font(TextStyle::new(12.5, 600.0)).color(t.text))
        .child(el().w_full().h(1.0).fill(t.card_border))
        .child(inspector_summary_row(
            t,
            "Timeline",
            format!("{} – {}", timecode(start), timecode(end)),
        ))
        .child(inspector_summary_row(t, "Length", timecode(gap)))
        .child(el().w_full().h(1.0).fill(t.card_border))
        .child(
            text("This space shows black in the preview and exports as black frames with silence. Delete it to close the gap and pull later clips left.")
                .font(TINY)
                .color(t.text_secondary)
                .wrap(),
        );
    col().w_full().gap(12.0).child(summary).child(
        Button::new("Delete gap")
            .icon(&ICON_TRASH)
            .variant(ButtonVariant::Danger)
            .control_size(ControlSize::Small)
            .help("Close this gap and pull later clips left")
            .on_press(move |s: &mut State| {
                s.editor_close_gap(index);
                s.editor_clear_selection();
            })
            .build(kit)
            .key("editor-gap-delete")
            .w_full(),
    )
}

fn inspector_section(t: &tok::Theme, title: &str, body: El) -> El {
    col().w_full().gap(10.0).child(text(title).font(SECTION).color(t.text)).child(body)
}

fn summary_badge(label: impl Into<String>, fill: Color, text_color: Color) -> El {
    let label: String = label.into();
    el().px(7.0)
        .py(2.0)
        .radius(5.0)
        .fill(fill)
        .child(text(label).font(TextStyle::new(10.0, 600.0)).color(text_color))
}

fn segment_inspector(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    index: usize,
    active: InspectorTab,
) -> El {
    let Some(edits) = &s.edits else { return col() };
    let spans = edits.spans();
    let Some(span) = spans.get(index).copied() else { return col() };
    let length = span.length();
    let before: f64 =
        spans[..index].iter().map(|item| item.gap_before.max(0.0) + item.length()).sum();
    let timeline_start = before + span.gap_before.max(0.0);
    let timeline_end = timeline_start + length;
    let source_id = if span.source == 0 {
        None
    } else {
        edits.sources.get(usize::from(span.source) - 1).cloned()
    };
    let source_name = if span.source == 0 {
        s.selected().map(clip_title).unwrap_or_else(|| "Primary clip".into())
    } else if let Some(id) = &source_id {
        s.clips.iter().find(|clip| &clip.clip_id == id).map(clip_title).unwrap_or_else(|| {
            id.rsplit(['/', '\\'])
                .next()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or("External clip")
                .to_string()
        })
    } else {
        format!("Source {}", span.source)
    };
    let prepared = if span.source == 0 {
        s.prepared.as_ref()
    } else {
        source_id.as_ref().and_then(|id| s.editor.extra_sources.get(id))
    };
    let mut meta_parts = Vec::new();
    if let Some(clip) = prepared.filter(|clip| clip.width > 0 && clip.height > 0) {
        meta_parts.push(format!("{}×{}", clip.width, clip.height));
    }
    let fps = if span.source == 0 {
        s.selected().map(|clip| clip.fps)
    } else {
        source_id
            .as_ref()
            .and_then(|id| s.clips.iter().find(|clip| &clip.clip_id == id).map(|clip| clip.fps))
    };
    if let Some(fps) = fps.filter(|fps| *fps > 0) {
        meta_parts.push(format!("{fps} fps"));
    }
    let source_meta = meta_parts.join(" · ");

    let body_w = inspector_body_width(s);
    let mut summary = inspector_card(t)
        .gap(8.0)
        .child(
            col()
                .w_full()
                .gap(2.0)
                .child(text(source_name).font(TextStyle::new(12.5, 600.0)).color(t.text).truncate())
                .child(text(source_meta).font(TINY).color(t.text_secondary).truncate()),
        )
        .child(el().w_full().h(1.0).fill(t.card_border))
        .child(inspector_summary_row(
            t,
            "Source",
            format!("{} – {}", timecode(span.start), timecode(span.end)),
        ))
        .child(inspector_summary_row(
            t,
            "Timeline",
            format!("{} – {}", timecode(timeline_start), timecode(timeline_end)),
        ))
        .child(inspector_summary_row(t, "Length", timecode(length)));
    let mut badge_items = Vec::new();
    if span.is_freeze() {
        badge_items.push(summary_badge("Freeze", kit.c.text_accent.alpha(0.18), t.text));
    } else if (span.speed - 1.0).abs() > 1e-3 {
        badge_items.push(summary_badge(
            format!("{:.2}×", span.speed),
            kit.c.text_accent.alpha(0.18),
            t.text,
        ));
    }
    if span.reverse {
        badge_items.push(summary_badge("Reverse", kit.c.text_accent.alpha(0.14), t.text));
    }
    if !span.transform.is_identity() {
        badge_items.push(summary_badge("Framed", t.control_off, t.text_secondary));
    }
    if edits.audio_detached {
        badge_items.push(summary_badge("Detached", t.control_off, t.text_secondary));
    } else if (span.volume - 1.0).abs() > 1e-3 {
        badge_items.push(summary_badge(
            format!("Vol {:.0}%", span.volume * 100.0),
            t.control_off,
            t.text_secondary,
        ));
    }
    if !badge_items.is_empty() {
        summary = summary
            .child(el().w_full().h(1.0).fill(t.card_border))
            .child(row().w_full().gap(5.0).children(badge_items));
    }

    // Transform / Framing
    let transform = span.transform;
    let transform_section = inspector_section(
        t,
        "Transform",
        col()
            .w_full()
            .gap(10.0)
            .child(inspector_slider_row(
                t,
                "Scale",
                format!("{:.0}%", transform.scale * 100.0),
                Slider::new("editor-segment-scale", transform.scale)
                    .range(0.1..=8.0)
                    .step(0.01)
                    .label("Video scale")
                    .hide_label()
                    .fill()
                    .on_change(move |s: &mut State, value, done| {
                        s.editor_set_segment_scale_live(index, value, done);
                    })
                    .build(kit),
            ))
            .child(inspector_slider_row(
                t,
                "Rotation",
                format!("{:.0}°", transform.rotation),
                Slider::new("editor-segment-rotation", transform.rotation)
                    .range(-180.0..=180.0)
                    .step(1.0)
                    .label("Video rotation")
                    .hide_label()
                    .fill()
                    .on_change(move |s: &mut State, value, done| {
                        s.editor_set_segment_rotation_live(index, value, done);
                    })
                    .build(kit),
            ))
            .child(inspector_slider_row(
                t,
                "X offset",
                format!("{:+.0}%", transform.offset_x * 100.0),
                Slider::new("editor-segment-x", transform.offset_x)
                    .range(-0.5..=0.5)
                    .step(0.01)
                    .label("Video horizontal offset")
                    .hide_label()
                    .fill()
                    .on_change(move |s: &mut State, value, done| {
                        s.editor_set_segment_offset_live(index, value, transform.offset_y, done);
                    })
                    .build(kit),
            ))
            .child(inspector_slider_row(
                t,
                "Y offset",
                format!("{:+.0}%", transform.offset_y * 100.0),
                Slider::new("editor-segment-y", transform.offset_y)
                    .range(-0.5..=0.5)
                    .step(0.01)
                    .label("Video vertical offset")
                    .hide_label()
                    .fill()
                    .on_change(move |s: &mut State, value, done| {
                        s.editor_set_segment_offset_live(index, transform.offset_x, value, done);
                    })
                    .build(kit),
            ))
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .child(
                        Button::new("Reset")
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .help("Reset scale, offset and rotation")
                            .disabled(transform.is_identity())
                            .on_press(move |s: &mut State| s.editor_reset_segment_transform(index))
                            .build(kit)
                            .key("editor-segment-reset")
                            .grow(1.0),
                    )
                    .child(
                        Button::new("Fit")
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .help("Fit the whole picture inside the frame")
                            .on_press(move |s: &mut State| s.editor_fit_segment(index))
                            .build(kit)
                            .key("editor-segment-fit")
                            .grow(1.0),
                    )
                    .child(
                        Button::new("Fill")
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .help("Scale the picture to fill the frame")
                            .on_press(move |s: &mut State| s.editor_fill_segment(index))
                            .build(kit)
                            .key("editor-segment-fill")
                            .grow(1.0),
                    ),
            ),
    );

    // Playback
    let speed = span.speed;
    let is_freeze = span.is_freeze();
    let preset_index = match speed {
        value if (value - 0.5).abs() < 0.01 => 0,
        value if (value - 1.0).abs() < 0.01 => 1,
        value if (value - 2.0).abs() < 0.01 => 2,
        value if (value - 4.0).abs() < 0.01 => 3,
        _ => 1,
    };
    let playback_section = inspector_section(
        t,
        "Playback",
        col()
            .w_full()
            .gap(10.0)
            .child(field(
                t,
                "Speed",
                SegmentedControl::new(
                    &["0.5×", "1×", "2×", "4×"],
                    Some(if is_freeze { 1 } else { preset_index }),
                )
                .label("Segment speed")
                .width(Some(body_w))
                .on_pick(move |s: &mut State, selection, _| {
                    let speed = match selection {
                        0 => 0.5,
                        1 => 1.0,
                        2 => 2.0,
                        _ => 4.0,
                    };
                    s.editor_set_segment_speed(index, speed);
                })
                .build(kit)
                .key("editor-segment-speed"),
            ))
            .child(inspector_switch_row(
                t,
                "Freeze frame",
                "Hold one frame for this span",
                Switch::new(is_freeze)
                    .standard()
                    .label("Freeze frame")
                    .hide_label()
                    .on_toggle(move |s: &mut State| {
                        let current = s
                            .edits
                            .as_ref()
                            .and_then(|edits| edits.spans().get(index).copied())
                            .is_some_and(|span| span.is_freeze());
                        s.editor_set_segment_freeze(index, !current);
                    })
                    .build(kit)
                    .key("editor-segment-freeze"),
            ))
            .child(inspector_switch_row(
                t,
                "Reverse",
                "Play this span backwards",
                Switch::new(span.reverse)
                    .standard()
                    .label("Reverse")
                    .hide_label()
                    .on_toggle(move |s: &mut State| {
                        let current = s
                            .edits
                            .as_ref()
                            .and_then(|edits| edits.spans().get(index).copied())
                            .is_some_and(|span| span.reverse);
                        s.editor_set_segment_reverse(index, !current);
                    })
                    .build(kit)
                    .key("editor-segment-reverse"),
            )),
    );

    // Transition
    let transition_section = if index + 1 < spans.len() {
        let transition_index = match span.transition {
            laqtah_contract::TransitionKind::None => 0,
            laqtah_contract::TransitionKind::Fade => 1,
            laqtah_contract::TransitionKind::FadeWhite => 2,
        };
        inspector_section(
            t,
            "Transition",
            col()
                .w_full()
                .gap(10.0)
                .child(field(
                    t,
                    "To next span",
                    SegmentedControl::new(&["None", "Fade", "Fade white"], Some(transition_index))
                        .label("Transition to next span")
                        .width(Some(body_w))
                        .on_pick(move |s: &mut State, selection, _| {
                            s.editor_set_segment_transition(
                                index,
                                laqtah_contract::TransitionKind::ALL
                                    .get(selection)
                                    .copied()
                                    .unwrap_or(laqtah_contract::TransitionKind::None),
                            );
                        })
                        .build(kit)
                        .key("editor-segment-transition"),
                ))
                .child(inspector_slider_row(
                    t,
                    "Duration",
                    format!("{:.1} s", span.transition_seconds),
                    Slider::new("editor-segment-transition-length", span.transition_seconds as f32)
                        .range(0.1..=2.0)
                        .step(0.1)
                        .label("Transition length")
                        .hide_label()
                        .fill()
                        .disabled(span.transition == laqtah_contract::TransitionKind::None)
                        .on_change(move |s: &mut State, value, done| {
                            s.editor_set_segment_transition_seconds_live(
                                index,
                                f64::from(value),
                                done,
                            );
                        })
                        .build(kit),
                )),
        )
    } else {
        inspector_section(
            t,
            "Transition",
            text("No next span. Transitions run between this span and the one after it.")
                .font(TINY)
                .color(t.text_secondary)
                .wrap(),
        )
    };

    // Freeze frame presets
    let freeze_section = inspector_section(
        t,
        "Freeze frame at playhead",
        col()
            .w_full()
            .gap(6.0)
            .child(
                row()
                    .w_full()
                    .gap(5.0)
                    .child(
                        Button::new("0.5s")
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press(|s: &mut State| s.editor_insert_freeze(0.5))
                            .build(kit)
                            .key("editor-freeze-0-5")
                            .grow(1.0),
                    )
                    .child(
                        Button::new("1s")
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press(|s: &mut State| s.editor_insert_freeze(1.0))
                            .build(kit)
                            .key("editor-freeze-1")
                            .grow(1.0),
                    )
                    .child(
                        Button::new("3s")
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press(|s: &mut State| s.editor_insert_freeze(3.0))
                            .build(kit)
                            .key("editor-freeze-3")
                            .grow(1.0),
                    )
                    .child(
                        Button::new("5s")
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .on_press(|s: &mut State| s.editor_insert_freeze(5.0))
                            .build(kit)
                            .key("editor-freeze-5")
                            .grow(1.0),
                    ),
            )
            .child(
                text("Splits at the playhead and inserts a freeze; clamped to the source clip when needed.")
                    .font(TINY)
                    .color(t.text_secondary)
                    .wrap(),
            ),
    );

    // General actions
    let general = col().w_full().gap(12.0).child(summary).child(
        col()
            .w_full()
            .gap(8.0)
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(
                        Button::new("Split")
                            .icon(&ICON_SPLIT)
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .help("Split the span at the playhead")
                            .on_press(|s: &mut State| s.editor_split())
                            .build(kit)
                            .key("editor-inspector-split")
                            .grow(1.0),
                    )
                    .child(
                        Button::new("Duplicate")
                            .icon(&ICON_DUPLICATE)
                            .variant(ButtonVariant::Outline)
                            .control_size(ControlSize::Small)
                            .help("Duplicate this segment")
                            .on_press(|s: &mut State| s.editor_duplicate_segment())
                            .build(kit)
                            .key("editor-inspector-duplicate")
                            .grow(1.0),
                    ),
            )
            .child(
                Button::new("Delete segment")
                    .icon(&ICON_TRASH)
                    .variant(ButtonVariant::Danger)
                    .control_size(ControlSize::Small)
                    .disabled(spans.len() <= 1)
                    .on_press(|s: &mut State| s.editor_delete_segment())
                    .build(kit)
                    .key("editor-inspector-delete")
                    .w_full(),
            ),
    );

    // Audio
    let detached_audio = edits.audio_detached;
    let can_detach = detached_audio
        || s.prepared.as_ref().is_some_and(|clip| !clip.tracks.is_empty())
        || span.source > 0;
    let audio_section = {
        let mut body = col().w_full().gap(10.0);
        if detached_audio {
            body = body.child(
                text("Audio is detached. Relink it to use these segment controls, or edit the audio clips directly.")
                    .font(TINY)
                    .color(t.text_secondary)
                    .wrap(),
            );
        } else {
            body = body
                .child(inspector_slider_row(
                    t,
                    "Volume",
                    format!("{:.0}%", span.volume * 100.0),
                    Slider::new("editor-segment-volume", span.volume)
                        .range(0.0..=2.0)
                        .step(0.01)
                        .label("Segment audio volume")
                        .hide_label()
                        .fill()
                        .on_change(move |s: &mut State, value, done| {
                            s.editor_set_segment_volume_live(index, value, done);
                        })
                        .build(kit),
                ))
                .child(inspector_fade_pair(
                    t,
                    format!("{:.1} s", span.fade_in),
                    Slider::new("editor-segment-fade-in", span.fade_in)
                        .range(0.0..=10.0)
                        .step(0.1)
                        .label("Segment audio fade in")
                        .hide_label()
                        .fill()
                        .on_change(move |s: &mut State, value, done| {
                            s.editor_set_segment_fade_in_live(index, f64::from(value), done);
                        })
                        .build(kit),
                    format!("{:.1} s", span.fade_out),
                    Slider::new("editor-segment-fade-out", span.fade_out)
                        .range(0.0..=10.0)
                        .step(0.1)
                        .label("Segment audio fade out")
                        .hide_label()
                        .fill()
                        .on_change(move |s: &mut State, value, done| {
                            s.editor_set_segment_fade_out_live(index, f64::from(value), done);
                        })
                        .build(kit),
                ));
        }
        if !detached_audio
            && span.source == 0
            && let Some(tracks) = audio_track_mute_section(t, kit, s)
        {
            body = body.child(el().w_full().h(1.0).fill(t.card_border)).child(tracks);
        }
        let audio_note = if span.source != 0 {
            Some("Audio follows the source clip.")
        } else if s.prepared.as_ref().is_none_or(|clip| clip.tracks.is_empty()) {
            Some("No recorded audio tracks.")
        } else {
            None
        };
        if let Some(note) = audio_note {
            body = body.child(text(note).font(TINY).color(t.text_secondary).wrap());
        }
        body = body.child(
            Button::new(if detached_audio { "Relink audio" } else { "Detach audio" })
                .icon(if detached_audio { &ICON_LINK } else { &ICON_AUDIO })
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .disabled(!can_detach)
                .on_press(move |s: &mut State| {
                    if detached_audio {
                        s.editor_relink_audio();
                    } else {
                        s.editor_detach_audio();
                    }
                })
                .build(kit)
                .key("editor-segment-detach-audio")
                .w_full(),
        );
        inspector_section(t, "Audio", body)
    };

    let body = match active {
        InspectorTab::Transform => transform_section,
        InspectorTab::Audio => audio_section,
        InspectorTab::Playback => col()
            .w_full()
            .gap(16.0)
            .child(playback_section)
            .child(transition_section)
            .child(freeze_section),
        _ => general,
    };
    col().w_full().gap(12.0).child(body)
}

#[derive(Clone, Copy)]
enum OverlayKind {
    Text(usize),
    Graphic(usize),
    Caption(usize),
}

#[derive(Clone, Copy)]
struct OverlayEntry {
    layer: u16,
    kind: OverlayKind,
}

#[derive(Clone, Copy)]
enum TrackKind {
    Overlay(usize),
    Video,
    Audio { source: u16, stream_index: u32, number: usize },
}

struct TrackRow {
    kind: TrackKind,
    height: f32,
    color: Color,
}

const AUDIO_TRACK_COLORS: [&str; 6] =
    ["#9a8cff", "#5cc8d6", "#e0ad67", "#f08ca8", "#88d18a", "#7fb2ff"];

fn audio_track_color(number: usize) -> Color {
    hex(AUDIO_TRACK_COLORS[number.saturating_sub(1) % AUDIO_TRACK_COLORS.len()])
}

fn timeline(t: &tok::Theme, kit: &Kit, s: &State, cx: &Cx<State>) -> El {
    let Some(edits) = &s.edits else {
        return col();
    };
    let Some(prepared) = &s.prepared else {
        return col();
    };
    let content_total = edits.duration().max(0.0);
    let layout_edits = edits;
    let layout_total = layout_edits.duration().max(0.001);
    let playhead = s.playhead().clamp(0.0, content_total);

    // Like OpenCut/Cutline tracks, every overlay owns a persistent layer. Moving a clip in
    // time never re-packs rows; only dragging vertically changes its layer. Keep the row
    // layout from the pre-drag snapshot until release so the active drag element is never
    // reparented mid-gesture.
    let overlay_basis = s.editor.drag_origin.as_ref().unwrap_or(edits);
    let overlays: Vec<OverlayEntry> = overlay_basis
        .texts
        .iter()
        .enumerate()
        .map(|(index, text)| OverlayEntry { layer: text.layer, kind: OverlayKind::Text(index) })
        .chain(overlay_basis.graphics.iter().enumerate().map(|(index, graphic)| OverlayEntry {
            layer: graphic.layer,
            kind: OverlayKind::Graphic(index),
        }))
        .chain(overlay_basis.captions.iter().enumerate().map(|(index, cue)| OverlayEntry {
            layer: cue.layer,
            kind: OverlayKind::Caption(index),
        }))
        .collect();
    let overlay_lane_count =
        overlays.iter().map(|entry| entry.layer as usize + 1).max().unwrap_or(0);
    let mut overlay_lanes: Vec<Vec<usize>> = vec![Vec::new(); overlay_lane_count];
    for (index, entry) in overlays.iter().enumerate() {
        if let Some(lane) = overlay_lanes.get_mut(entry.layer as usize) {
            lane.push(index);
        }
    }
    let mut rows = Vec::new();
    rows.push(TrackRow { kind: TrackKind::Video, height: VIDEO_LANE_H, color: t.text_secondary });
    for layer in 0..overlay_lanes.len() {
        rows.push(TrackRow {
            kind: TrackKind::Overlay(layer),
            height: TEXT_LANE_H,
            color: kit.c.text_accent,
        });
    }
    // Audio tracks stay off the timeline until the user explicitly detaches them.
    if edits.audio_detached {
        let primary_audio_count = prepared.tracks.len();
        for (position, track) in prepared.tracks.iter().enumerate() {
            let number = position + 1;
            rows.push(TrackRow {
                kind: TrackKind::Audio { source: 0, stream_index: track.stream_index, number },
                height: AUDIO_LANE_H,
                color: audio_track_color(number),
            });
        }
        let mut extra_tracks: Vec<(u16, u32)> = edits
            .audio_clips
            .iter()
            .filter(|clip| clip.source > 0)
            .map(|clip| (clip.source, clip.stream_index))
            .collect();
        extra_tracks.sort_unstable();
        extra_tracks.dedup();
        for (index, (source, stream_index)) in extra_tracks.into_iter().enumerate() {
            let number = primary_audio_count + index + 1;
            rows.push(TrackRow {
                kind: TrackKind::Audio { source, stream_index, number },
                height: AUDIO_LANE_H,
                color: audio_track_color(number),
            });
        }
    }
    let tracks_h: f32 = rows.iter().map(|row| row.height).sum();
    let body_h = RULER_H + tracks_h + rows.len() as f32 * TRACK_GAP + TIMELINE_PAD_Y * 2.0;
    // By default the deck fits its tracks plus a little breathing room; dragging the
    // divider stores an explicit height, and extra tracks scroll inside the panel.
    let (effective_assets_w, effective_inspector_w, _) = s.editor_layout();
    let assets_w = if s.editor.assets_open { effective_assets_w } else { 0.0 };
    let inspector_w = if matches!(s.editor.selection, EditorSelection::None) {
        0.0
    } else {
        effective_inspector_w
    };
    let fallback = (s.window.0 - assets_w - inspector_w - 30.0).max(260.0);
    let viewport_w = cx
        .layout_size("editor-timeline-scroll")
        .map(|size| size[0])
        .filter(|width| *width > 80.0)
        .unwrap_or(fallback);
    let base_content_w = (viewport_w - TL_PAD * 2.0).max(80.0);
    // Never rescale mid-gesture: trimming and moving freeze the reference length until
    // release, when the view catches up. Zoom multiplies the fitted pixels-per-second. The
    // reference includes the trailing workspace so empty drop space is always visible.
    let reference = if s.editor.drag_segment.is_some()
        || s.editor.drag_clip.is_some()
        || s.editor.drag_audio.is_some()
    {
        s.editor.timeline_view.max(0.1)
    } else {
        s.editor_view_duration().max(0.1)
    };
    let zoom = s.editor_timeline_zoom();
    let pps_f64 = base_content_w as f64 / reference.max(0.1) * f64::from(zoom);
    let content_w = ((reference * pps_f64) as f32).max(base_content_w);
    let view = f64::from(content_w) / pps_f64.max(1e-6);
    let pps = pps_f64 as f32;
    let total_w = content_w + TL_PAD * 2.0;
    let has_hscroll = content_w > base_content_w + 0.5;
    let hscroll_h = if has_hscroll { 12.0 } else { 0.0 };
    let panel_h = s.editor_timeline_height(TOOLBAR_H + body_h + hscroll_h);
    let visible_body_h = (panel_h - TOOLBAR_H - hscroll_h).max(40.0);

    // Toolbar
    let selection_segment = matches!(s.editor.selection, EditorSelection::Segment(_));
    let can_delete = match &s.editor.selection {
        EditorSelection::Segment(_) => edits.segments.len() > 1,
        EditorSelection::Text(_)
        | EditorSelection::Graphic(_)
        | EditorSelection::Caption(_)
        | EditorSelection::AudioClip(_)
        | EditorSelection::Gap(_) => true,
        _ => false,
    };
    let selected_info = match &s.editor.selection {
        EditorSelection::Segment(index) => {
            let span = edits.spans().get(*index).copied();
            let mut info = format!("Segment {} of {}", index + 1, edits.spans().len());
            if let Some(span) = span {
                if span.is_freeze() {
                    info.push_str(" · Freeze");
                } else if (span.speed - 1.0).abs() > 1e-6 {
                    info.push_str(&format!(" · {:.2}×", span.speed));
                }
                if span.reverse {
                    info.push_str(" · Reverse");
                }
            }
            info
        }
        EditorSelection::Text(id) => edits.texts.iter().find(|text| &text.id == id).map_or_else(
            || "Text overlay".into(),
            |text| {
                format!(
                    "Text · Layer {} · {}",
                    u32::from(text.layer) + 1,
                    text.text.lines().next().unwrap_or("Text")
                )
            },
        ),
        EditorSelection::Graphic(id) => {
            edits.graphics.iter().find(|graphic| &graphic.id == id).map_or_else(
                || "Graphic".into(),
                |graphic| {
                    format!("{} · Layer {}", graphic_name(graphic), u32::from(graphic.layer) + 1)
                },
            )
        }
        EditorSelection::Caption(id) => {
            edits.captions.iter().find(|cue| &cue.id == id).map_or_else(
                || "Caption".into(),
                |cue| {
                    format!(
                        "Caption · Layer {} · {}",
                        u32::from(cue.layer) + 1,
                        cue.text.lines().next().unwrap_or("Caption")
                    )
                },
            )
        }
        EditorSelection::AudioClip(id) => {
            edits.audio_clips.iter().find(|clip| &clip.id == id).map_or_else(
                || "Audio clip".into(),
                |clip| {
                    format!(
                        "Audio · {} · {}–{}",
                        audio_track_label(s, clip.source, clip.stream_index),
                        timecode(clip.start),
                        timecode(clip.end)
                    )
                },
            )
        }
        EditorSelection::Gap(index) => edits.segments.get(*index).map_or_else(
            || "Empty space".into(),
            |span| format!("Empty space · {}", timecode(span.gap_before)),
        ),
        EditorSelection::None => String::new(),
    };
    let zoom_can_in = zoom < MAX_TIMELINE_ZOOM - 0.001;
    let zoom_can_out = zoom > MIN_TIMELINE_ZOOM + 0.001;
    let compact_toolbar = viewport_w < 980.0;
    let mut toolbar = row()
        .key("editor-timeline-toolbar")
        .w_full()
        .h(TOOLBAR_H)
        .shrink_by(0.0)
        .center_y()
        .gap(12.0)
        .px(16.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.card_border)
        .child(
            row()
                .key("editor-timeline-edit-actions")
                .gap(4.0)
                .center_y()
                .child(
                    Button::new("Split")
                        .icon(&ICON_SPLIT)
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .help("Split at the playhead (S)")
                        .on_press(|s: &mut State| s.editor_split())
                        .build(kit)
                        .key("editor-split"),
                )
                .child(
                    Button::new("Duplicate")
                        .icon(&ICON_DUPLICATE)
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .help("Duplicate the selected segment")
                        .disabled(!selection_segment)
                        .on_press(|s: &mut State| s.editor_duplicate_segment())
                        .build(kit)
                        .key("editor-duplicate"),
                )
                .child(
                    Button::new("Delete")
                        .icon(&ICON_TRASH)
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .help("Delete the selected segment or text (Del)")
                        .disabled(!can_delete)
                        .on_press(|s: &mut State| s.editor_delete_selection())
                        .build(kit)
                        .key("editor-delete"),
                ),
        )
        .child(el().w(1.0).h(18.0).fill(t.card_border))
        .child(
            Button::new("Add text")
                .icon(&ICON_TEXT)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .help("Add a text overlay at the playhead")
                .on_press(|s: &mut State| s.editor_add_text_default())
                .build(kit)
                .key("editor-toolbar-add-text"),
        )
        .child(el().w(1.0).h(18.0).fill(t.card_border))
        .child(
            row()
                .key("editor-timeline-zoom")
                .gap(4.0)
                .center_y()
                .child(
                    IconButton::new(&ICON_ZOOM_OUT)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .help(format!("Zoom timeline out (Ctrl+-) · {:.0}%", zoom * 100.0))
                        .disabled(!zoom_can_out)
                        .on_press(|s: &mut State, tx: &mut rune::Tx| {
                            s.editor_timeline_zoom_by(tx, 0.8)
                        })
                        .build(kit)
                        .key("editor-timeline-zoom-out"),
                )
                .child(
                    IconButton::new(&ICON_ZOOM_IN)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .help(format!("Zoom timeline in (Ctrl+=) · {:.0}%", zoom * 100.0))
                        .disabled(!zoom_can_in)
                        .on_press(|s: &mut State, tx: &mut rune::Tx| {
                            s.editor_timeline_zoom_by(tx, 1.25)
                        })
                        .build(kit)
                        .key("editor-timeline-zoom-in"),
                )
                .child(
                    IconButton::new(&ICON_FIT)
                        .variant(IconButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .help("Fit the whole edit to the timeline width (Ctrl+0)")
                        .disabled(!zoom_can_out)
                        .on_press(|s: &mut State, tx: &mut rune::Tx| s.editor_timeline_fit(tx))
                        .build(kit)
                        .key("editor-timeline-zoom-fit"),
                ),
        )
        .child(el().grow(1.0).min_w(0.0));
    if !compact_toolbar {
        toolbar = toolbar
            .child(text(selected_info).font(TINY).color(t.text_secondary).truncate())
            .child(el().w(1.0).h(18.0).fill(t.card_border));
    }
    let toolbar = toolbar.child(
        text(format!("{} / {}", timecode(playhead), timecode(edits.duration())))
            .font(TINY_MONO)
            .color(t.text_secondary),
    );

    // Lanes
    let ruler_at = TL_PAD + (playhead as f32 * pps).clamp(0.0, content_w);
    let content_end_x = TL_PAD + (layout_total as f32 * pps).clamp(0.0, content_w);
    let mut lanes = col()
        .key("editor-timeline-lanes")
        .w(total_w)
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .py(TIMELINE_PAD_Y)
        .gap(TRACK_GAP);

    // Ruler. Ticks follow the visible window width so zooming keeps a readable density.
    let visible_seconds = f64::from(base_content_w) / pps_f64.max(1e-6);
    let step = tick_step(visible_seconds.max(0.2));
    let seek = move |s: &mut State, x: f32, lane_w: f32, phase: Phase, cancelled: bool| {
        let raw = f64::from((x - TL_PAD) / pps.max(1e-4));
        let at = raw.clamp(0.0, content_total);
        if phase == Phase::Up {
            if !cancelled {
                s.editor_seek(at);
            }
        } else {
            s.editor_seek(at);
        }
        let _ = lane_w;
    };
    let mut ruler = el()
        .key("editor-ruler")
        .w_full()
        .h(RULER_H)
        .shrink_by(0.0)
        .sticky_top(0.0)
        .fill(t.card)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.card_border)
        .cursor(Cursor::ResizeColumn)
        .role("slider")
        .label("Timeline position")
        .range_value(playhead, 0.0, edits.duration().max(0.1))
        .range_step(1.0)
        .focusable(true)
        .on_step(|s: &mut State, steps, _| {
            let now = s.playhead();
            s.editor_seek(now + f64::from(steps));
        })
        .on_drag(move |s: &mut State, drag, _| {
            seek(s, drag.x, drag.w, drag.phase, drag.cancelled());
        });
    let mut tick = 0.0;
    let mut count = 0usize;
    while tick <= view + 1e-6 && count < 512 {
        let x = TL_PAD + (tick / view) as f32 * content_w;
        let major = (tick / step - (tick / step).round()).abs() < 1e-6;
        if major {
            ruler = ruler
                .child(el().absolute(x, 14.0).w(1.0).h(8.0).fill(t.text_secondary.alpha(0.35)))
                .child(
                    el().absolute((x + 3.0).min(total_w - 34.0), 2.0)
                        .child(text(ruler_label(tick)).font(TINY_MONO).color(t.text_secondary)),
                );
        }
        tick += if step >= 2.0 { step / 2.0 } else { step };
        count += 1;
    }
    lanes = lanes.child(ruler);

    // Continue the time grid across the whole lane area so empty workspace reads as timeline,
    // not as a separate blank panel.
    let grid_step = if step >= 2.0 { step / 2.0 } else { step };
    let mut grid_lines = el()
        .key("editor-timeline-grid")
        .absolute(TL_PAD, RULER_H)
        .w(content_w)
        .h((body_h - RULER_H).max(0.0))
        .inert()
        .a11y_hidden();
    let mut grid_tick = grid_step;
    let mut grid_count = 0usize;
    while grid_tick < view - 1e-6 && grid_count < 256 {
        let x = (grid_tick / view) as f32 * content_w;
        if x > 1.0 && x < content_w - 1.0 {
            grid_lines = grid_lines
                .child(el().absolute(x, 0.0).w(1.0).h_full().fill(t.text_secondary.alpha(0.055)));
        }
        grid_tick += grid_step;
        grid_count += 1;
    }

    // Track lanes in the same order as the rails.
    for track in rows.iter() {
        let lane = match track.kind {
            TrackKind::Overlay(layer) => overlay_lane(
                t,
                kit,
                s,
                layout_edits,
                view,
                content_w,
                track.height,
                layer,
                &overlays,
                &overlay_lanes[layer],
            ),
            TrackKind::Video => video_lane(
                t,
                kit,
                s,
                prepared,
                edits,
                layout_edits,
                view,
                content_w,
                track.height,
                pps,
                seek,
            ),
            TrackKind::Audio { source, stream_index, number } => audio_lane(
                t,
                kit,
                s,
                edits,
                view,
                content_w,
                track.height,
                track.color,
                source,
                stream_index,
                number,
                pps,
                seek,
            ),
        };
        lanes = lanes.child(lane);
    }
    let drop_pps = f64::from(pps.max(1e-4));
    let drop_total = view;
    lanes = lanes
        .accepts_payload(|s: &State, payload: &DragPayload| {
            payload.is::<TimelineClipDrag>()
                && s.editor_ready()
                && s.connection == Connection::Ready
        })
        .on_payload_hover(move |s: &mut State, hover: &PayloadHover, _| {
            let Some(drag) = hover.payload().downcast_ref::<TimelineClipDrag>() else {
                return;
            };
            let duration = drag.duration;
            let time = hover.point().filter(|_| hover.over()).map(|point| {
                let raw =
                    ((f64::from(point.x) - f64::from(TL_PAD)) / drop_pps).clamp(0.0, drop_total);
                s.editor_clip_drop_time_for(duration, raw)
            });
            if s.editor.clip_drop_time != time {
                s.editor_set_clip_drop_time(time);
            }
        })
        .on_payload_drop(move |s: &mut State, payload: &DragPayload, point: PointerEvent, _| {
            let time = ((f64::from(point.x) - f64::from(TL_PAD)) / drop_pps).clamp(0.0, drop_total);
            s.editor_set_clip_drop_time(None);
            if let Some(drag) = payload.downcast_ref::<TimelineClipDrag>().cloned() {
                s.editor_drop_timeline_clip(&drag, time);
            }
        });

    let mut overlay = el()
        .key("editor-playhead")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .inert()
        .a11y_hidden()
        .child(
            el().absolute(ruler_at - 1.0, 0.0).w(2.0).h_full().fill(kit.c.text_accent).radius(1.0),
        )
        .child(
            el().absolute(ruler_at - 5.0, 0.0).w(10.0).h(7.0).radius(3.0).fill(kit.c.text_accent),
        );
    if let Some(snap) = s.editor.snap_time {
        let snap_x = TL_PAD + (snap as f32 * pps).clamp(0.0, content_w);
        overlay = overlay.child(
            el().key("editor-snap-line")
                .absolute(snap_x - 1.0, 0.0)
                .w(2.0)
                .h_full()
                .fill(Color::WHITE.alpha(0.7))
                .radius(1.0),
        );
    }
    if layout_total + 0.001 < view {
        let lanes_end_x = TL_PAD + content_w;
        let empty_x = content_end_x;
        let dragging = s.editor.clip_drop_time.is_some();
        // Let the lane bands and backgrounds continue through the trailing workspace; only
        // tint it while a clip is being dragged over the timeline.
        overlay = overlay.child(
            el().key("editor-timeline-space")
                .absolute(empty_x, 0.0)
                .w((lanes_end_x - empty_x).max(0.0))
                .h_full()
                .fill(if dragging { kit.c.text_accent.alpha(0.05) } else { Color::TRANSPARENT }),
        );
        let workspace_w = lanes_end_x - empty_x;
        if dragging && workspace_w > 84.0 {
            overlay = overlay.child(
                el().key("editor-workspace-label").absolute(empty_x + 9.0, RULER_H + 12.0).child(
                    text("DROP SPACE")
                        .font(TextStyle::new(9.0, 600.0))
                        .color(t.text_secondary.alpha(0.55)),
                ),
            );
        }
        overlay = overlay.child(
            el().key("editor-timeline-end")
                .absolute(empty_x - 0.5, 0.0)
                .w(1.0)
                .h_full()
                .fill(t.text_secondary.alpha(0.28)),
        );
    }
    if let Some((drag_index, drag_start)) = s.editor.drag_segment {
        let layout_spans = layout_edits.spans();
        let current_spans = edits.spans();
        if let (Some(origin), Some(current)) =
            (layout_spans.get(drag_index).copied(), current_spans.get(drag_index).copied())
        {
            let before: f64 = layout_spans[..drag_index]
                .iter()
                .map(|span| span.gap_before.max(0.0) + span.length())
                .sum();
            let gap = origin.gap_before.max(0.0);
            let _ = current;
            let edge = if drag_start { before + gap } else { before + gap + current.length() };
            let guide_x = TL_PAD + (edge as f32 * pps).clamp(0.0, content_w);
            overlay = overlay.child(
                el().key("editor-trim-guide")
                    .absolute(guide_x - 1.0, 0.0)
                    .w(2.0)
                    .h_full()
                    .fill(kit.c.text_accent.alpha(0.85))
                    .radius(1.0),
            );
        }
    }
    if let Some(drop_time) = s.editor.clip_drop_time {
        let drop_x = TL_PAD + (drop_time as f32 * pps).clamp(0.0, content_w);
        overlay = overlay
            .child(
                el().key("editor-clip-drop-line")
                    .absolute(drop_x - 1.0, 0.0)
                    .w(2.0)
                    .h_full()
                    .radius(1.0)
                    .fill(Color::WHITE.alpha(0.88)),
            )
            .child(
                el().key("editor-clip-drop-knob")
                    .absolute(drop_x - 5.0, 0.0)
                    .w(10.0)
                    .h(7.0)
                    .radius(3.0)
                    .fill(kit.c.text_accent),
            );
    }

    let hscroll = if has_hscroll {
        let track_w = (viewport_w - TL_PAD * 2.0).max(40.0);
        let max_scroll = (total_w - viewport_w).max(0.0);
        let ratio = (viewport_w / total_w.max(1.0)).clamp(0.06, 1.0);
        let thumb_w = (track_w * ratio).clamp(28.0, track_w);
        let travel = (track_w - thumb_w).max(1.0);
        let thumb_x = (s.editor.timeline_scroll_x / max_scroll.max(1.0)).clamp(0.0, 1.0) * travel;
        let thumb = el()
            .key("editor-timeline-hscroll-thumb")
            .absolute(thumb_x, 0.0)
            .w(thumb_w)
            .h(6.0)
            .radius(3.0)
            .fill(kit.c.text_accent.alpha(0.6))
            .hover(kit.c.text_accent.alpha(0.88))
            .cursor(Cursor::Pointer)
            .role("slider")
            .label("Timeline horizontal scroll")
            .range_value(
                f64::from(s.editor.timeline_scroll_x),
                0.0,
                f64::from(max_scroll.max(0.001)),
            )
            .range_step(f64::from((max_scroll / 20.0).max(1.0)))
            .focusable(true)
            .on_key(move |s: &mut State, event, tx| {
                let step = (max_scroll / 10.0).max(1.0);
                let target = match &event.key {
                    rune::Key::Left => s.editor.timeline_scroll_x - step,
                    rune::Key::Right => s.editor.timeline_scroll_x + step,
                    rune::Key::PageUp => s.editor.timeline_scroll_x - max_scroll * 0.5,
                    rune::Key::PageDown => s.editor.timeline_scroll_x + max_scroll * 0.5,
                    rune::Key::Home => 0.0,
                    rune::Key::End => max_scroll,
                    _ => return false,
                };
                let x = target.clamp(0.0, max_scroll);
                tx.scroll_to_x("editor-timeline-scroll", x);
                s.editor.timeline_scroll_x = x;
                true
            })
            .on_drag(move |s: &mut State, drag, tx| match drag.phase {
                Phase::Down => {
                    drag.data = s.editor.timeline_scroll_x.clamp(0.0, max_scroll);
                }
                Phase::Move => {
                    let x = (drag.data + drag.dx * max_scroll / travel).clamp(0.0, max_scroll);
                    tx.scroll_to_x("editor-timeline-scroll", x);
                    s.editor.timeline_scroll_x = x;
                }
                Phase::Up => {
                    let x = if drag.cancelled() {
                        drag.data
                    } else {
                        s.editor.timeline_scroll_x.clamp(0.0, max_scroll)
                    };
                    tx.scroll_to_x("editor-timeline-scroll", x);
                    s.editor.timeline_scroll_x = x;
                }
            });
        Some(
            row()
                .key("editor-timeline-hscroll")
                .w_full()
                .h(12.0)
                .shrink_by(0.0)
                .px(TL_PAD)
                .center_y()
                .child(
                    el().w_full()
                        .h(6.0)
                        .child(
                            el().absolute(0.0, 2.0)
                                .w_full()
                                .h(2.0)
                                .radius(1.0)
                                .fill(t.card_border)
                                .inert()
                                .a11y_hidden(),
                        )
                        .child(thumb),
                ),
        )
    } else {
        None
    };

    let scroll = col()
        .key("editor-timeline-scroll")
        .w_full()
        .h(visible_body_h)
        .shrink_by(0.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .scroll_xy()
        .on_scroll_offset_state(|s: &mut State, pos: ScrollPos, tx: &mut rune::Tx| {
            let x = pos.offset[0];
            let max = pos.max[0];
            let vw = pos.viewport[0];
            if !x.is_finite() || !max.is_finite() || !vw.is_finite() {
                tx.live_only();
                return;
            }
            let changed = (s.editor.timeline_scroll_x - x).abs() > 0.25
                || (s.editor.timeline_scroll_max - max).abs() > 0.5
                || (s.editor.timeline_scroll_viewport_w - vw).abs() > 0.5;
            if changed {
                s.editor.timeline_scroll_x = x;
                s.editor.timeline_scroll_max = max;
                s.editor.timeline_scroll_viewport_w = vw;
            } else {
                tx.live_only();
            }
        })
        .child(
            row()
                .key("editor-timeline-body")
                .w(total_w)
                .h(body_h)
                .shrink_by(0.0)
                .min_h(0.0)
                .child(grid_lines)
                .child(lanes)
                .child(overlay),
        );
    let mut panel = col()
        .key("editor-timeline-panel")
        .w_full()
        .h(panel_h)
        .shrink_by(0.0)
        .fill(t.card)
        .child(toolbar)
        .child(scroll);
    if let Some(hscroll) = hscroll {
        panel = panel.child(hscroll);
    }
    col()
        .key("editor-timeline-dock")
        .w_full()
        .shrink_by(0.0)
        .child(resize_handle_row(t, kit, s, panel_h))
        .child(panel)
}

fn text_clip(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    overlay: &laqtah_contract::TextOverlay,
    view: f64,
    content_w: f32,
    height: f32,
) -> El {
    let selected = matches!(&s.editor.selection, EditorSelection::Text(id) if id == &overlay.id);
    let x = TL_PAD + (overlay.start / view) as f32 * content_w;
    let width = (((overlay.end - overlay.start) / view) as f32 * content_w).max(18.0);
    let clip_width = width.min(content_w - (x - TL_PAD)).max(12.0);
    let label = if overlay.text.trim().is_empty() {
        "Text".to_string()
    } else {
        overlay.text.lines().next().unwrap_or("Text").to_string()
    };
    let id = overlay.id.clone();
    let move_id = id.clone();
    let key_id = id.clone();
    let select_id = id.clone();
    let left_edge_id = id.clone();
    let right_edge_id = id.clone();
    let left_key_id = id.clone();
    let right_key_id = id.clone();
    let pps = content_w / view as f32;
    let mut clip = row()
        .key(format!("editor-text-clip-{}", overlay.id))
        .absolute(x, 5.0)
        .w(clip_width)
        .h(height - 10.0)
        .radius(6.0)
        .cursor(Cursor::Pointer)
        .role("button")
        .label(format!("Text overlay {label}"))
        .focusable(true)
        .border(
            if selected { 1.5 } else { 1.0 },
            if selected { kit.c.text_accent } else { kit.c.text_accent.alpha(0.45) },
        )
        .fill(kit.c.text_accent.alpha(if selected { 0.26 } else { 0.15 }))
        .on_key(move |s: &mut State, event, _| {
            if timeline_activate_key(event) {
                s.editor_select(EditorSelection::Text(select_id.clone()));
                return true;
            }
            if let Some(delta) = timeline_key_delta(event) {
                s.editor_key_text_move(&key_id, delta);
                return true;
            }
            if timeline_delete_key(event) {
                s.editor_select(EditorSelection::Text(select_id.clone()));
                s.editor_delete_selection();
                return true;
            }
            false
        })
        .on_drag(move |s: &mut State, drag, _| match drag.phase {
            Phase::Down => s.editor_begin_text_timeline(&move_id),
            Phase::Move => s.editor_drag_text_timeline(&move_id, f64::from(drag.dx / pps), drag.dy),
            Phase::Up => {
                if drag.cancelled() {
                    s.editor_cancel_drag();
                } else {
                    s.editor_commit_drag();
                }
            }
        })
        .center_y()
        .px(7.0)
        .gap(4.0)
        .child(rune::icon(&ICON_TEXT, 10.0).color(kit.c.text_accent))
        .child(text(label).font(TINY).color(t.text).truncate().grow(1.0).min_w(0.0));
    let duration = (overlay.end - overlay.start).max(0.01);
    for (key_index, key) in overlay.keyframes.iter().enumerate() {
        let marker_x =
            ((key.at / duration) as f32 * clip_width - 3.0).clamp(2.0, (clip_width - 8.0).max(2.0));
        clip = clip.child(
            el().key(format!("editor-text-key-{}-{key_index}", overlay.id))
                .absolute(marker_x, 2.0)
                .size(6.0, 6.0)
                .radius(3.0)
                .fill(Color::WHITE)
                .border(1.0, kit.c.text_accent)
                .inert(),
        );
    }
    if selected {
        let start_pps = pps;
        let end_pps = pps;
        clip = clip
            .child(
                el().key(format!("editor-text-start-{}", overlay.id))
                    .absolute(0.0, 0.0)
                    .w(9.0)
                    .h_full()
                    .cursor(Cursor::ResizeColumn)
                    .role("slider")
                    .label("Trim text overlay start")
                    .focusable(true)
                    .on_key(move |s: &mut State, event, _| {
                        if let Some(delta) = timeline_key_delta(event) {
                            s.editor_key_text_trim(&left_key_id, true, delta);
                            return true;
                        }
                        false
                    })
                    .on_drag(move |s: &mut State, drag, _| match drag.phase {
                        Phase::Down => s.editor_begin_text_timeline(&left_edge_id),
                        Phase::Move => s.editor_drag_text_edge(
                            &left_edge_id,
                            true,
                            f64::from(drag.dx / start_pps),
                        ),
                        Phase::Up => {
                            if drag.cancelled() {
                                s.editor_cancel_drag();
                            } else {
                                s.editor_commit_drag();
                            }
                        }
                    })
                    .child(
                        el().absolute(1.5, (height - 10.0) / 2.0 - 6.0)
                            .w(3.0)
                            .h(12.0)
                            .radius(1.5)
                            .fill(Color::WHITE),
                    ),
            )
            .child(
                el().key(format!("editor-text-end-{}", overlay.id))
                    .absolute(clip_width - 9.0, 0.0)
                    .w(9.0)
                    .h_full()
                    .cursor(Cursor::ResizeColumn)
                    .role("slider")
                    .label("Trim text overlay end")
                    .focusable(true)
                    .on_key(move |s: &mut State, event, _| {
                        if let Some(delta) = timeline_key_delta(event) {
                            s.editor_key_text_trim(&right_key_id, false, delta);
                            return true;
                        }
                        false
                    })
                    .on_drag(move |s: &mut State, drag, _| match drag.phase {
                        Phase::Down => s.editor_begin_text_timeline(&right_edge_id),
                        Phase::Move => s.editor_drag_text_edge(
                            &right_edge_id,
                            false,
                            f64::from(drag.dx / end_pps),
                        ),
                        Phase::Up => {
                            if drag.cancelled() {
                                s.editor_cancel_drag();
                            } else {
                                s.editor_commit_drag();
                            }
                        }
                    })
                    .child(
                        el().absolute(4.5, (height - 10.0) / 2.0 - 6.0)
                            .w(3.0)
                            .h(12.0)
                            .radius(1.5)
                            .fill(Color::WHITE),
                    ),
            );
    }
    clip
}

#[allow(clippy::too_many_arguments)]
fn graphic_clip(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    overlay: &GraphicOverlay,
    view: f64,
    content_w: f32,
    height: f32,
    color: Color,
) -> El {
    let selected = matches!(&s.editor.selection, EditorSelection::Graphic(id) if id == &overlay.id);
    let pps = content_w / view as f32;
    let x = TL_PAD + (overlay.start / view) as f32 * content_w;
    let width = (((overlay.end - overlay.start) / view) as f32 * content_w).max(18.0);
    let clip_width = width.min(content_w - (x - TL_PAD)).max(12.0);
    let label = graphic_name(overlay);
    let id = overlay.id.clone();
    let move_id = id.clone();
    let key_id = id.clone();
    let left_edge_id = id.clone();
    let right_edge_id = id.clone();
    let left_key_id = id.clone();
    let right_key_id = id.clone();
    let mut clip = row()
        .key(format!("editor-graphic-clip-{}", overlay.id))
        .absolute(x, 5.0)
        .w(clip_width)
        .h(height - 10.0)
        .radius(6.0)
        .cursor(Cursor::Pointer)
        .role("button")
        .label(format!("Graphic overlay {label}"))
        .focusable(true)
        .border(
            if selected { 1.5 } else { 1.0 },
            if selected { kit.c.text_accent } else { color.alpha(0.45) },
        )
        .fill(color.alpha(if selected { 0.26 } else { 0.15 }))
        .on_key(move |s: &mut State, event, _| {
            if timeline_activate_key(event) {
                s.editor_select(EditorSelection::Graphic(key_id.clone()));
                return true;
            }
            if let Some(delta) = timeline_key_delta(event) {
                s.editor_key_graphic_move(&key_id, delta);
                return true;
            }
            if timeline_delete_key(event) {
                s.editor_select(EditorSelection::Graphic(key_id.clone()));
                s.editor_delete_selection();
                return true;
            }
            false
        })
        .on_drag(move |s: &mut State, drag, _| match drag.phase {
            Phase::Down => s.editor_begin_graphic_timeline(&move_id),
            Phase::Move => {
                s.editor_drag_graphic_timeline(&move_id, f64::from(drag.dx / pps), drag.dy)
            }
            Phase::Up => {
                if drag.cancelled() {
                    s.editor_cancel_drag();
                } else {
                    s.editor_commit_drag();
                }
            }
        })
        .center_y()
        .px(7.0)
        .gap(4.0)
        .child(rune::icon(&ICON_GRAPHIC, 10.0).color(color))
        .child(text(label).font(TINY).color(t.text).truncate().grow(1.0).min_w(0.0));
    if selected {
        let start_pps = pps;
        let end_pps = pps;
        clip = clip
            .child(
                el().key(format!("editor-graphic-start-{}", overlay.id))
                    .absolute(0.0, 0.0)
                    .w(9.0)
                    .h_full()
                    .cursor(Cursor::ResizeColumn)
                    .role("slider")
                    .label("Trim graphic overlay start")
                    .focusable(true)
                    .on_key(move |s: &mut State, event, _| {
                        if let Some(delta) = timeline_key_delta(event) {
                            s.editor_key_graphic_trim(&left_key_id, true, delta);
                            return true;
                        }
                        false
                    })
                    .on_drag(move |s: &mut State, drag, _| match drag.phase {
                        Phase::Down => s.editor_begin_graphic_timeline(&left_edge_id),
                        Phase::Move => s.editor_drag_graphic_edge(
                            &left_edge_id,
                            true,
                            f64::from(drag.dx / start_pps),
                        ),
                        Phase::Up => {
                            if drag.cancelled() {
                                s.editor_cancel_drag();
                            } else {
                                s.editor_commit_drag();
                            }
                        }
                    })
                    .child(
                        el().absolute(1.5, (height - 10.0) / 2.0 - 6.0)
                            .w(3.0)
                            .h(12.0)
                            .radius(1.5)
                            .fill(Color::WHITE),
                    ),
            )
            .child(
                el().key(format!("editor-graphic-end-{}", overlay.id))
                    .absolute(clip_width - 9.0, 0.0)
                    .w(9.0)
                    .h_full()
                    .cursor(Cursor::ResizeColumn)
                    .role("slider")
                    .label("Trim graphic overlay end")
                    .focusable(true)
                    .on_key(move |s: &mut State, event, _| {
                        if let Some(delta) = timeline_key_delta(event) {
                            s.editor_key_graphic_trim(&right_key_id, false, delta);
                            return true;
                        }
                        false
                    })
                    .on_drag(move |s: &mut State, drag, _| match drag.phase {
                        Phase::Down => s.editor_begin_graphic_timeline(&right_edge_id),
                        Phase::Move => s.editor_drag_graphic_edge(
                            &right_edge_id,
                            false,
                            f64::from(drag.dx / end_pps),
                        ),
                        Phase::Up => {
                            if drag.cancelled() {
                                s.editor_cancel_drag();
                            } else {
                                s.editor_commit_drag();
                            }
                        }
                    })
                    .child(
                        el().absolute(4.5, (height - 10.0) / 2.0 - 6.0)
                            .w(3.0)
                            .h(12.0)
                            .radius(1.5)
                            .fill(Color::WHITE),
                    ),
            );
    }
    clip
}

#[allow(clippy::too_many_arguments)]
fn caption_clip(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    cue: &laqtah_contract::CaptionCue,
    view: f64,
    content_w: f32,
    height: f32,
    color: Color,
) -> El {
    let selected = matches!(&s.editor.selection, EditorSelection::Caption(id) if id == &cue.id);
    let pps = content_w / view as f32;
    let x = TL_PAD + (cue.start / view) as f32 * content_w;
    let width = (((cue.end - cue.start) / view) as f32 * content_w).max(18.0);
    let clip_width = width.min(content_w - (x - TL_PAD)).max(12.0);
    let label = if cue.text.trim().is_empty() {
        "Caption".to_string()
    } else {
        cue.text.lines().next().unwrap_or("Caption").to_string()
    };
    let id = cue.id.clone();
    let move_id = id.clone();
    let key_id = id.clone();
    let left_edge_id = id.clone();
    let right_edge_id = id.clone();
    let left_key_id = id.clone();
    let right_key_id = id.clone();
    let mut clip = row()
        .key(format!("editor-caption-clip-{}", cue.id))
        .absolute(x, 5.0)
        .w(clip_width)
        .h(height - 10.0)
        .radius(6.0)
        .cursor(Cursor::Pointer)
        .role("button")
        .label(format!("Caption {label}"))
        .focusable(true)
        .border(
            if selected { 1.5 } else { 1.0 },
            if selected { kit.c.text_accent } else { color.alpha(0.45) },
        )
        .fill(color.alpha(if selected { 0.26 } else { 0.15 }))
        .on_key(move |s: &mut State, event, _| {
            if timeline_activate_key(event) {
                s.editor_select(EditorSelection::Caption(key_id.clone()));
                return true;
            }
            if let Some(delta) = timeline_key_delta(event) {
                s.editor_key_caption_move(&key_id, delta);
                return true;
            }
            if timeline_delete_key(event) {
                s.editor_select(EditorSelection::Caption(key_id.clone()));
                s.editor_delete_selection();
                return true;
            }
            false
        })
        .on_drag(move |s: &mut State, drag, _| match drag.phase {
            Phase::Down => s.editor_begin_caption_timeline(&move_id),
            Phase::Move => {
                s.editor_drag_caption_timeline(&move_id, f64::from(drag.dx / pps), drag.dy)
            }
            Phase::Up => {
                if drag.cancelled() {
                    s.editor_cancel_drag();
                } else {
                    s.editor_commit_drag();
                }
            }
        })
        .center_y()
        .px(7.0)
        .gap(4.0)
        .child(rune::icon(&ICON_CAPTION, 10.0).color(color))
        .child(text(label).font(TINY).color(t.text).truncate().grow(1.0).min_w(0.0));
    if selected {
        let start_pps = pps;
        let end_pps = pps;
        clip = clip
            .child(
                el().key(format!("editor-caption-start-{}", cue.id))
                    .absolute(0.0, 0.0)
                    .w(9.0)
                    .h_full()
                    .cursor(Cursor::ResizeColumn)
                    .role("slider")
                    .label("Trim caption start")
                    .focusable(true)
                    .on_key(move |s: &mut State, event, _| {
                        if let Some(delta) = timeline_key_delta(event) {
                            s.editor_key_caption_trim(&left_key_id, true, delta);
                            return true;
                        }
                        false
                    })
                    .on_drag(move |s: &mut State, drag, _| match drag.phase {
                        Phase::Down => s.editor_begin_caption_timeline(&left_edge_id),
                        Phase::Move => s.editor_drag_caption_edge(
                            &left_edge_id,
                            true,
                            f64::from(drag.dx / start_pps),
                        ),
                        Phase::Up => {
                            if drag.cancelled() {
                                s.editor_cancel_drag();
                            } else {
                                s.editor_commit_drag();
                            }
                        }
                    })
                    .child(
                        el().absolute(1.5, (height - 10.0) / 2.0 - 6.0)
                            .w(3.0)
                            .h(12.0)
                            .radius(1.5)
                            .fill(Color::WHITE),
                    ),
            )
            .child(
                el().key(format!("editor-caption-end-{}", cue.id))
                    .absolute(clip_width - 9.0, 0.0)
                    .w(9.0)
                    .h_full()
                    .cursor(Cursor::ResizeColumn)
                    .role("slider")
                    .label("Trim caption end")
                    .focusable(true)
                    .on_key(move |s: &mut State, event, _| {
                        if let Some(delta) = timeline_key_delta(event) {
                            s.editor_key_caption_trim(&right_key_id, false, delta);
                            return true;
                        }
                        false
                    })
                    .on_drag(move |s: &mut State, drag, _| match drag.phase {
                        Phase::Down => s.editor_begin_caption_timeline(&right_edge_id),
                        Phase::Move => s.editor_drag_caption_edge(
                            &right_edge_id,
                            false,
                            f64::from(drag.dx / end_pps),
                        ),
                        Phase::Up => {
                            if drag.cancelled() {
                                s.editor_cancel_drag();
                            } else {
                                s.editor_commit_drag();
                            }
                        }
                    })
                    .child(
                        el().absolute(4.5, (height - 10.0) / 2.0 - 6.0)
                            .w(3.0)
                            .h(12.0)
                            .radius(1.5)
                            .fill(Color::WHITE),
                    ),
            );
    }
    clip
}

#[allow(clippy::too_many_arguments)]
fn overlay_lane(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    edits: &EditModel,
    view: f64,
    content_w: f32,
    height: f32,
    layer: usize,
    overlays: &[OverlayEntry],
    indices: &[usize],
) -> El {
    let lane_key = if layer == 0 {
        "editor-overlay-lane".to_string()
    } else {
        format!("editor-overlay-lane-{layer}")
    };
    let mut lane = el()
        .key(lane_key)
        .w_full()
        .h(height)
        .shrink_by(0.0)
        .on_press(State::editor_clear_selection)
        .child(
            el().absolute(TL_PAD, 3.0)
                .w(content_w)
                .h(height - 6.0)
                .radius(6.0)
                .fill(t.bg.alpha(0.22))
                .inert()
                .a11y_hidden(),
        );
    for &index in indices {
        let Some(entry) = overlays.get(index) else { continue };
        let clip = match entry.kind {
            OverlayKind::Text(index) => edits
                .texts
                .get(index)
                .map(|overlay| text_clip(t, kit, s, overlay, view, content_w, height)),
            OverlayKind::Graphic(index) => edits.graphics.get(index).map(|overlay| {
                graphic_clip(t, kit, s, overlay, view, content_w, height, tok::accent(2, true))
            }),
            OverlayKind::Caption(index) => edits.captions.get(index).map(|cue| {
                caption_clip(t, kit, s, cue, view, content_w, height, tok::accent(3, true))
            }),
        };
        if let Some(clip) = clip {
            lane = lane.child(clip);
        }
    }
    lane
}

#[allow(clippy::too_many_arguments)]
fn video_lane(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    prepared: &PreparedClip,
    edits: &EditModel,
    layout_edits: &EditModel,
    view: f64,
    content_w: f32,
    height: f32,
    pps: f32,
    seek: impl Fn(&mut State, f32, f32, Phase, bool) + Copy + 'static,
) -> El {
    let mut lane = el()
        .key("editor-video-lane")
        .w_full()
        .h(height)
        .shrink_by(0.0)
        .cursor(Cursor::ResizeColumn)
        .on_drag(move |s: &mut State, drag, _| {
            seek(s, drag.x, drag.w, drag.phase, drag.cancelled());
        });
    let current_spans = edits.spans();
    let layout_spans = layout_edits.spans();
    let selected_segment = match s.editor.selection {
        EditorSelection::Segment(index) => Some(index),
        _ => None,
    };
    let aspect = if prepared.width > 0 && prepared.height > 0 {
        prepared.width as f32 / prepared.height as f32
    } else {
        16.0 / 9.0
    };
    let mut base = 0.0;
    let mut shift = 0.0;
    let mut trim_tooltip: Option<El> = None;
    for (index, layout_span) in layout_spans.iter().enumerate() {
        let current_span = current_spans.get(index).copied().unwrap_or(*layout_span);
        let dragging = s.editor.drag_segment.filter(|(drag_index, _)| *drag_index == index);
        let span = if dragging.is_some() { current_span } else { *layout_span };
        let length = span.length();
        let layout_length = layout_span.length();
        let layout_gap = layout_span.gap_before.max(0.0);
        let delta = length - layout_length;
        let (start_gap, following_shift) = match dragging {
            Some((_, is_start)) => {
                if is_start {
                    if delta < 0.0 { (-delta, 0.0) } else { (0.0, delta) }
                } else {
                    (0.0, delta.max(0.0))
                }
            }
            None => (0.0, 0.0),
        };
        if layout_gap > 0.004 {
            let gap_x = TL_PAD + ((base + shift) / view) as f32 * content_w;
            let gap_w = (layout_gap / view) as f32 * content_w;
            let selected = matches!(
                s.editor.selection,
                EditorSelection::Gap(selected) if selected == index
            );
            let selectable = s.editor.drag_segment.is_none() && s.editor.drag_clip.is_none();
            let gap_index = index;
            let mut gap = el()
                .key(format!("editor-gap-{index}"))
                .absolute(gap_x, 6.0)
                .w(gap_w.max(2.0))
                .h(height - 12.0)
                .radius(4.0)
                .clip_rounded(4.0)
                .fill(if selected { kit.c.text_accent.alpha(0.08) } else { t.bg.alpha(0.16) })
                .center_y()
                .px(5.0);
            if selected {
                gap = gap.border(1.5, kit.c.text_accent);
            }
            if selectable {
                gap = gap
                    .role("button")
                    .label(format!("Gap {} — press Delete to remove", timecode(layout_gap)))
                    .focusable(true)
                    .cursor(Cursor::Pointer)
                    .on_key(move |s: &mut State, event, _| {
                        if timeline_activate_key(event) {
                            s.editor_select(EditorSelection::Gap(gap_index));
                            return true;
                        }
                        if timeline_delete_key(event) {
                            s.editor_close_gap(gap_index);
                            return true;
                        }
                        false
                    })
                    .on_press(move |s: &mut State| {
                        s.editor_select(EditorSelection::Gap(gap_index));
                    });
            } else {
                gap = gap.inert().a11y_hidden();
            }
            lane = lane.child(gap);
        }
        let x = TL_PAD + ((base + shift + layout_gap + start_gap) / view) as f32 * content_w;
        let width = ((length / view) as f32 * content_w).max(10.0);
        let selected = selected_segment == Some(index);
        let external_source = (span.source > 0)
            .then(|| edits.sources.get(usize::from(span.source) - 1).cloned())
            .flatten();
        let external_pixels = external_source
            .as_ref()
            .and_then(|id| s.thumbnails.get(id))
            .map(|image| image.pixels());
        let frames = ((width / (height * aspect).max(20.0)).ceil() as usize).clamp(1, 18);
        let cells = (0..frames)
            .map(|cell| {
                let fraction = if frames <= 1 { 0.5 } else { (cell as f64 + 0.5) / frames as f64 };
                let source = span.source_at(fraction * length);
                let mut frame = el()
                    .key(format!("editor-film-{index}-{cell}"))
                    .grow(1.0)
                    .min_w(0.0)
                    .h_full()
                    .fill(t.control_track);
                let pixels = if span.source == 0 {
                    s.editor_strip.as_ref().and_then(|strip| strip.frame(strip.sample_at(source)))
                } else {
                    external_pixels
                };
                if let Some(pixels) = pixels {
                    frame = frame.child(
                        el().absolute(0.0, 0.0)
                            .w_full()
                            .h_full()
                            .pixels_fit(pixels, SurfaceFit::Fill),
                    );
                }
                frame
            })
            .collect::<Vec<_>>();
        let strip = row().w_full().h_full().clip_rounded(5.0).children(cells);
        let block_key = format!("editor-segment-{index}");
        let select_index = index;
        let mut block = el()
            .key(format!("{block_key}-block"))
            .absolute(x, 4.0)
            .w(width.min(content_w - (x - TL_PAD)).max(10.0))
            .h(height - 8.0)
            .radius(6.0)
            .clip_rounded(6.0)
            .cursor(if dragging.is_some() || s.editor.drag_clip == Some(index) {
                Cursor::Grabbing
            } else {
                Cursor::Grab
            })
            .role("button")
            .label(format!("Video clip {}", index + 1))
            .focusable(true)
            .border(
                if selected { 1.5 } else { 1.0 },
                if selected { kit.c.text_accent } else { t.card_border },
            )
            .fill(t.control_track)
            .on_key(move |s: &mut State, event, _| {
                if timeline_activate_key(event) {
                    s.editor_select(EditorSelection::Segment(select_index));
                    return true;
                }
                if let Some(delta) = timeline_key_delta(event) {
                    s.editor_key_move_clip(select_index, delta);
                    return true;
                }
                if timeline_delete_key(event) {
                    s.editor_select(EditorSelection::Segment(select_index));
                    s.editor_delete_selection();
                    return true;
                }
                false
            })
            .on_secondary_press(move |s: &mut State, press, _| {
                s.editor_open_context_menu(select_index, press.x, press.y);
            })
            .on_drag(move |s: &mut State, drag, _| match drag.phase {
                Phase::Down => {
                    s.editor_select(EditorSelection::Segment(select_index));
                    s.editor_begin_clip_move(select_index);
                }
                Phase::Move => {
                    s.editor_drag_clip_move(select_index, f64::from(drag.dx / pps));
                }
                Phase::Up => {
                    if drag.cancelled() {
                        s.editor_cancel_drag();
                    } else {
                        s.editor_commit_drag();
                    }
                }
            })
            .child(strip)
            .child(
                el().absolute(0.0, 0.0)
                    .w_full()
                    .h_full()
                    .justify_end()
                    .items_end()
                    .padding(3.0)
                    .inert()
                    .child(
                        text(timecode(length))
                            .font(TINY_MONO)
                            .color(Color::WHITE.alpha(0.9))
                            .a11y_hidden(),
                    ),
            );
        let clip_label = if span.source == 0 {
            s.selected().map(clip_title).unwrap_or_else(|| format!("Clip {}", index + 1))
        } else {
            external_source
                .as_ref()
                .map(|id| {
                    s.clips.iter().find(|clip| &clip.clip_id == id).map(clip_title).unwrap_or_else(
                        || {
                            id.rsplit(['/', '\\'])
                                .next()
                                .filter(|name| !name.trim().is_empty())
                                .unwrap_or("External clip")
                                .to_string()
                        },
                    )
                })
                .unwrap_or_else(|| format!("Clip {}", index + 1))
        };
        block = block.child(
            el().absolute(6.0, 4.0)
                .max_w((width.min(content_w - (x - TL_PAD)) - 16.0).max(20.0))
                .radius(4.0)
                .px(4.0)
                .py(1.0)
                .fill(Color::BLACK.alpha(0.58))
                .inert()
                .a11y_hidden()
                .child(text(clip_label).font(TINY).color(Color::WHITE.alpha(0.92)).truncate()),
        );
        if span.transition != TransitionKind::None {
            block = block.child(
                el().absolute(4.0, 21.0)
                    .radius(4.0)
                    .px(4.0)
                    .py(1.0)
                    .fill(Color::BLACK.alpha(0.55))
                    .inert()
                    .child(
                        text(span.transition.label())
                            .font(TINY)
                            .color(Color::WHITE.alpha(0.9))
                            .a11y_hidden(),
                    ),
            );
        }
        let mut badge = String::new();
        if span.is_freeze() {
            badge.push_str("Freeze");
        } else if (span.speed - 1.0).abs() > 1e-6 {
            badge.push_str(&format!("{:.2}×", span.speed));
        }
        if span.reverse {
            if !badge.is_empty() {
                badge.push_str(" · ");
            }
            badge.push_str("Rev");
        }
        if !badge.is_empty() {
            block = block.child(
                el().absolute(
                    4.0,
                    if span.transition != TransitionKind::None { 36.0 } else { 21.0 },
                )
                .radius(4.0)
                .px(4.0)
                .py(1.0)
                .fill(kit.c.text_accent.alpha(0.78))
                .inert()
                .child(text(badge).font(TINY).color(Color::WHITE).a11y_hidden()),
            );
        }
        // Trim handles on every kept span; the selected span's handles are brighter.
        let left_key = format!("editor-segment-{index}-start");
        let right_key = format!("editor-segment-{index}-end");
        let left_index = index;
        let right_index = index;
        let left_pps = pps;
        let right_pps = pps;
        let left = el()
            .key(left_key)
            .absolute(0.0, 0.0)
            .w(10.0)
            .h_full()
            .cursor(Cursor::ResizeColumn)
            .role("slider")
            .label(format!("Trim start of segment {}", index + 1))
            .focusable(true)
            .on_key(move |s: &mut State, event, _| {
                if let Some(delta) = timeline_key_delta(event) {
                    s.editor_key_trim_segment(left_index, true, delta);
                    return true;
                }
                false
            })
            .on_drag(move |s: &mut State, drag, _| match drag.phase {
                Phase::Down => {
                    s.editor_select(EditorSelection::Segment(left_index));
                    s.editor_begin_segment_edge(left_index, true);
                }
                Phase::Move => {
                    s.editor_drag_segment_edge(left_index, true, f64::from(drag.dx / left_pps));
                }
                Phase::Up => {
                    if drag.cancelled() {
                        s.editor_cancel_drag();
                    } else {
                        s.editor_commit_drag();
                    }
                }
            })
            .child(
                el().absolute(2.0, (height - 8.0) / 2.0 - 8.0)
                    .w(3.0)
                    .h(16.0)
                    .radius(1.5)
                    .fill(Color::WHITE.alpha(if selected { 0.95 } else { 0.5 }))
                    .inert(),
            );
        let right = el()
            .key(right_key)
            .absolute(width.min(content_w - (x - TL_PAD)).max(10.0) - 10.0, 0.0)
            .w(10.0)
            .h_full()
            .cursor(Cursor::ResizeColumn)
            .role("slider")
            .label(format!("Trim end of segment {}", index + 1))
            .focusable(true)
            .on_key(move |s: &mut State, event, _| {
                if let Some(delta) = timeline_key_delta(event) {
                    s.editor_key_trim_segment(right_index, false, delta);
                    return true;
                }
                false
            })
            .on_drag(move |s: &mut State, drag, _| match drag.phase {
                Phase::Down => {
                    s.editor_select(EditorSelection::Segment(right_index));
                    s.editor_begin_segment_edge(right_index, false);
                }
                Phase::Move => {
                    s.editor_drag_segment_edge(right_index, false, f64::from(drag.dx / right_pps));
                }
                Phase::Up => {
                    if drag.cancelled() {
                        s.editor_cancel_drag();
                    } else {
                        s.editor_commit_drag();
                    }
                }
            })
            .child(
                el().absolute(5.0, (height - 8.0) / 2.0 - 8.0)
                    .w(3.0)
                    .h(16.0)
                    .radius(1.5)
                    .fill(Color::WHITE.alpha(if selected { 0.95 } else { 0.5 }))
                    .inert(),
            );
        block = block.child(left).child(right);
        lane = lane.child(block);
        if let Some((drag_index, drag_start)) = s.editor.drag_segment
            && drag_index == index
        {
            let edge_source =
                if drag_start { span.source_at(0.0) } else { span.source_at(span.length()) };
            let label =
                format!("{} {}", if drag_start { "In" } else { "Out" }, timecode(edge_source));
            let tooltip_w = 74.0;
            let tooltip_x = if drag_start { x } else { (x + width - tooltip_w).max(0.0) }
                .clamp(0.0, (content_w - tooltip_w).max(0.0));
            trim_tooltip = Some(
                el().key("editor-trim-tooltip")
                    .absolute(tooltip_x, 0.0)
                    .px(5.0)
                    .py(1.5)
                    .radius(4.0)
                    .fill(kit.c.text_accent)
                    .inert()
                    .a11y_hidden()
                    .child(text(label).font(TINY_MONO).color(Color::WHITE)),
            );
        } else if s.editor.drag_clip == Some(index) {
            let start = base + shift + layout_gap;
            let label = format!("Start {}", timecode(start));
            let tooltip_w = 88.0;
            let tooltip_x = x.clamp(0.0, (content_w - tooltip_w).max(0.0));
            trim_tooltip = Some(
                el().key("editor-move-tooltip")
                    .absolute(tooltip_x, 0.0)
                    .px(5.0)
                    .py(1.5)
                    .radius(4.0)
                    .fill(kit.c.text_accent)
                    .inert()
                    .a11y_hidden()
                    .child(text(label).font(TINY_MONO).color(Color::WHITE)),
            );
        }
        base += layout_gap + layout_length;
        shift += following_shift;
    }
    if let Some(tooltip) = trim_tooltip {
        lane = lane.child(tooltip);
    }
    lane
}

fn audio_layer_badge(t: &tok::Theme, number: usize, color: Color, muted: bool) -> El {
    el().px(3.5)
        .py(0.0)
        .shrink_by(0.0)
        .radius(3.0)
        .fill(if muted { t.control_off } else { hex("#090c12").alpha(0.78) })
        .border(1.0, if muted { t.card_border } else { color.alpha(0.25) })
        .child(text(format!("A{number}")).font(TextStyle::new(8.0, 750.0)).color(if muted {
            t.text_secondary
        } else {
            color
        }))
}

/// Compact floating label for a detached audio clip: the A1/A2/A3 badge and truncated track
/// name sit on a small dark chip over the waveform instead of taking a full header row away
/// from it.
#[allow(clippy::too_many_arguments)]
fn audio_clip_header(
    t: &tok::Theme,
    track_number: usize,
    label: String,
    color: Color,
    muted: bool,
    selected: bool,
    label_width: f32,
) -> El {
    row()
        .shrink_by(0.0)
        .gap(4.0)
        .center_y()
        .px(3.0)
        .py(1.0)
        .radius(4.0)
        .fill(hex("#090c12").alpha(0.72))
        .child(audio_layer_badge(t, track_number, color, muted))
        .child(
            text(label)
                .font(TextStyle::new(8.5, 600.0))
                .color(if muted {
                    t.text_secondary
                } else if selected {
                    hex("#eef4ff")
                } else {
                    hex("#dfe6f2")
                })
                .max_w(label_width.max(16.0))
                .truncate(),
        )
}

#[allow(clippy::too_many_arguments)]
fn audio_waveform_bars_row(
    mins: &[f32],
    maxs: &[f32],
    rms: &[f32],
    source_duration: f64,
    source_start: f64,
    source_end: f64,
    reverse: bool,
    width: f32,
    color: Color,
    height: f32,
) -> El {
    // One column per 1.25 pt keeps transients sharp without turning the canvas into a huge
    // list of draw operations when a long clip fills a wide timeline.
    let columns = (width.max(14.0) / 1.25).ceil().clamp(24.0, 600.0) as usize;
    let (min_samples, max_samples, rms_samples) = audio_waveform_envelope(
        mins,
        maxs,
        rms,
        source_duration,
        source_start,
        source_end,
        reverse,
        columns,
    );
    let mut low_levels = Vec::with_capacity(columns);
    let mut high_levels = Vec::with_capacity(columns);
    let mut rms_levels = Vec::with_capacity(columns);
    for index in 0..columns {
        let low = waveform_display_level(min_samples[index]);
        let high = waveform_display_level(max_samples[index]);
        let peak = high.max(-low);
        low_levels.push(low);
        high_levels.push(high);
        rms_levels.push(waveform_display_level(rms_samples[index]).min(peak).max(0.0));
    }
    let peak_color = color.alpha(0.40);
    let rms_color = color.alpha(0.95);
    let center_color = Color::WHITE.alpha(0.14);
    rune::canvas_with(move |[w, h], _scale| {
        let center_y = h / 2.0;
        rune::Shape::new()
            .fill(waveform_envelope_points(&low_levels, &high_levels, w, h), peak_color)
            .fill(waveform_ribbon_points(&rms_levels, w, h), rms_color)
            .stroke(vec![[0.0, center_y], [w.max(1.0), center_y]], 0.6, center_color)
    })
    .w_full()
    .min_w(0.0)
    .h(height)
    .inert()
    .a11y_hidden()
}

#[allow(clippy::too_many_arguments)]
fn audio_lane(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    edits: &EditModel,
    view: f64,
    content_w: f32,
    height: f32,
    color: Color,
    source: u16,
    stream_index: u32,
    track_number: usize,
    pps: f32,
    seek: impl Fn(&mut State, f32, f32, Phase, bool) + Copy + 'static,
) -> El {
    let label = audio_track_label(s, source, stream_index);
    let track = audio_track_for(s, source, stream_index);
    let mins = track.map(|track| track.min.as_slice()).unwrap_or(&[]);
    let maxs = track.map(|track| track.max.as_slice()).unwrap_or(&[]);
    let rms = track.map(|track| track.rms.as_slice()).unwrap_or(&[]);
    let source_duration = track.map(|track| track.duration_seconds).unwrap_or(0.0);
    let muted = source == 0
        && edits.tracks.iter().any(|track| track.stream_index == stream_index && track.muted);
    let lane_key = if source == 0 {
        format!("editor-audio-lane-{stream_index}")
    } else {
        format!("editor-audio-lane-{source}-{stream_index}")
    };
    let mut lane = el()
        .key(lane_key)
        .w_full()
        .h(height)
        .shrink_by(0.0)
        .cursor(Cursor::ResizeColumn)
        .on_drag(move |s: &mut State, drag, _| {
            seek(s, drag.x, drag.w, drag.phase, drag.cancelled());
        })
        .child(
            el().absolute(TL_PAD, 3.0)
                .w(content_w)
                .h(height - 6.0)
                .radius(5.0)
                .fill(t.bg.alpha(0.22))
                .inert()
                .a11y_hidden(),
        );
    let wave_color = if muted { t.text_secondary.alpha(0.7) } else { color };
    let selected_id = match &s.editor.selection {
        EditorSelection::AudioClip(id) => Some(id.as_str()),
        _ => None,
    };
    for clip in edits
        .audio_clips
        .iter()
        .filter(|clip| clip.source == source && clip.stream_index == stream_index)
    {
        if clip.start >= view || clip.duration() <= 1e-6 {
            continue;
        }
        let x = TL_PAD + (clip.start / view) as f32 * content_w;
        let avail = (content_w - (x - TL_PAD)).max(14.0);
        let width = ((clip.duration() / view) as f32 * content_w).max(14.0).min(avail);
        let selected = selected_id == Some(clip.id.as_str());
        let dragging = s.editor.drag_audio.as_ref().is_some_and(|drag| drag.id == clip.id);
        let move_id = clip.id.clone();
        let start_id = clip.id.clone();
        let end_id = clip.id.clone();
        let key_move_id = clip.id.clone();
        let key_start_id = clip.id.clone();
        let key_end_id = clip.id.clone();
        let block_width = width;
        let display_label =
            if label.trim().is_empty() { format!("Audio {stream_index}") } else { label.clone() };
        let clip_h = height - 8.0;
        let wave_h = (clip_h - 8.0).max(10.0);
        let inner_w = (width - 12.0).max(8.0);
        let mut block = el()
            .key(format!("editor-audio-clip-{}", clip.id))
            .absolute(x, 4.0)
            .w(width)
            .h(clip_h)
            .radius(5.0)
            .clip_rounded(5.0)
            .cursor(if dragging { Cursor::Grabbing } else { Cursor::Grab })
            .role("button")
            .label(format!("Audio clip {display_label}"))
            .focusable(true)
            .border(
                if selected && !muted { 1.5 } else { 1.0 },
                if selected && !muted {
                    kit.c.text_accent
                } else {
                    color.alpha(if muted { 0.16 } else { 0.30 })
                },
            )
            .fill(if selected && !muted {
                color.alpha(0.24)
            } else if muted {
                color.alpha(0.055)
            } else {
                color.alpha(0.14)
            })
            .opacity(if muted { 0.58 } else { 1.0 })
            .on_key(move |s: &mut State, event, _| {
                if timeline_activate_key(event) {
                    s.editor_select_audio_clip(key_move_id.clone());
                    return true;
                }
                if let Some(delta) = timeline_key_delta(event) {
                    s.editor_key_move_audio_clip(&key_move_id, delta);
                    return true;
                }
                if timeline_delete_key(event) {
                    s.editor_clear_selection();
                    s.editor_delete_audio_clip(&key_move_id);
                    return true;
                }
                false
            })
            .on_drag(move |s: &mut State, drag, _| match drag.phase {
                Phase::Down => s.editor_begin_audio_drag(&move_id, AudioDragEdge::Move),
                Phase::Move => {
                    s.editor_drag_audio(&move_id, AudioDragEdge::Move, f64::from(drag.dx / pps))
                }
                Phase::Up => {
                    if drag.cancelled() {
                        s.editor_cancel_drag();
                    } else {
                        s.editor_commit_drag();
                    }
                }
            })
            .child(el().absolute(6.0, 4.0).w(inner_w).h(wave_h).child(audio_waveform_bars_row(
                mins,
                maxs,
                rms,
                source_duration,
                clip.source_start,
                clip.source_end,
                clip.reverse,
                inner_w,
                wave_color,
                wave_h,
            )))
            .child(el().absolute(5.0, 2.0).child(audio_clip_header(
                t,
                track_number,
                display_label.clone(),
                color,
                muted,
                selected,
                (width - 48.0).max(16.0),
            )));
        let left = el()
            .key(format!("editor-audio-clip-{}-start", clip.id))
            .absolute(0.0, 0.0)
            .w(9.0)
            .h(clip_h)
            .cursor(Cursor::ResizeColumn)
            .role("slider")
            .label(format!("Trim start of {display_label} audio clip"))
            .focusable(true)
            .on_key(move |s: &mut State, event, _| {
                if let Some(delta) = timeline_key_delta(event) {
                    s.editor_key_trim_audio_clip(&key_start_id, AudioDragEdge::Start, delta);
                    return true;
                }
                false
            })
            .on_drag(move |s: &mut State, drag, _| match drag.phase {
                Phase::Down => s.editor_begin_audio_drag(&start_id, AudioDragEdge::Start),
                Phase::Move => {
                    s.editor_drag_audio(&start_id, AudioDragEdge::Start, f64::from(drag.dx / pps))
                }
                Phase::Up => {
                    if drag.cancelled() {
                        s.editor_cancel_drag();
                    } else {
                        s.editor_commit_drag();
                    }
                }
            })
            .child(
                el().absolute(3.0, clip_h / 2.0 - 7.0)
                    .w(2.0)
                    .h(14.0)
                    .radius(1.0)
                    .fill(if selected { Color::WHITE.alpha(0.94) } else { Color::TRANSPARENT })
                    .inert()
                    .a11y_hidden(),
            );
        let right = el()
            .key(format!("editor-audio-clip-{}-end", clip.id))
            .absolute((block_width - 9.0).max(0.0), 0.0)
            .w(9.0)
            .h(clip_h)
            .cursor(Cursor::ResizeColumn)
            .role("slider")
            .label(format!("Trim end of {display_label} audio clip"))
            .focusable(true)
            .on_key(move |s: &mut State, event, _| {
                if let Some(delta) = timeline_key_delta(event) {
                    s.editor_key_trim_audio_clip(&key_end_id, AudioDragEdge::End, delta);
                    return true;
                }
                false
            })
            .on_drag(move |s: &mut State, drag, _| match drag.phase {
                Phase::Down => s.editor_begin_audio_drag(&end_id, AudioDragEdge::End),
                Phase::Move => {
                    s.editor_drag_audio(&end_id, AudioDragEdge::End, f64::from(drag.dx / pps))
                }
                Phase::Up => {
                    if drag.cancelled() {
                        s.editor_cancel_drag();
                    } else {
                        s.editor_commit_drag();
                    }
                }
            })
            .child(
                el().absolute(4.0, clip_h / 2.0 - 7.0)
                    .w(2.0)
                    .h(14.0)
                    .radius(1.0)
                    .fill(if selected { Color::WHITE.alpha(0.94) } else { Color::TRANSPARENT })
                    .inert()
                    .a11y_hidden(),
            );
        block = block.child(left).child(right);
        lane = lane.child(block);
    }
    lane
}

fn context_menu(
    t: &tok::Theme,
    kit: &Kit,
    s: &State,
    menu: crate::editor::EditorContextMenu,
    overlays: &mut Vec<El>,
) {
    let menu_w = 214.0_f32;
    let menu_h = 342.0_f32;
    let x = menu.x.clamp(8.0, (s.window.0 - menu_w - 8.0).max(8.0));
    let y = menu.y.clamp(8.0, (s.window.1 - menu_h - 8.0).max(8.0));
    overlays.push(
        el().key("editor-context-menu-backdrop")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .hit()
            .on_press(|s: &mut State| s.editor_close_context_menu())
            .no_window_drag(),
    );
    let spans = s.edits.as_ref().map(|edits| edits.spans().len()).unwrap_or(0);
    let detached = s.edits.as_ref().is_some_and(|edits| edits.audio_detached);
    let can_delete = spans > 1;
    let panel = col()
        .key("editor-context-menu")
        .absolute(x, y)
        .w(menu_w)
        .padding(6.0)
        .gap(2.0)
        .radius(10.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .shadow(14.0, 32.0, Color::BLACK.alpha(0.45))
        .no_window_drag()
        .child(row().w_full().px(6.0).py(3.0).child(
            text(format!("Segment {}", menu.segment + 1)).font(TINY).color(t.text_secondary),
        ))
        .child(
            Button::new("Split at playhead")
                .icon(&ICON_SPLIT)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut State| {
                    s.editor_close_context_menu();
                    s.editor_split();
                })
                .build(kit)
                .key("editor-context-split")
                .w_full(),
        )
        .child(
            Button::new("Duplicate")
                .icon(&ICON_DUPLICATE)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut State| {
                    s.editor_close_context_menu();
                    s.editor_duplicate_segment();
                })
                .build(kit)
                .key("editor-context-duplicate")
                .w_full(),
        )
        .child(
            row()
                .w_full()
                .gap(4.0)
                .child(
                    Button::new("Freeze 0.5s")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| {
                            s.editor_close_context_menu();
                            s.editor_insert_freeze(0.5);
                        })
                        .build(kit)
                        .key("editor-context-freeze-0-5")
                        .grow(1.0),
                )
                .child(
                    Button::new("1s")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| {
                            s.editor_close_context_menu();
                            s.editor_insert_freeze(1.0);
                        })
                        .build(kit)
                        .key("editor-context-freeze-1")
                        .grow(1.0),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(4.0)
                .child(
                    Button::new("3s")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| {
                            s.editor_close_context_menu();
                            s.editor_insert_freeze(3.0);
                        })
                        .build(kit)
                        .key("editor-context-freeze-3")
                        .grow(1.0),
                )
                .child(
                    Button::new("5s")
                        .variant(ButtonVariant::Outline)
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut State| {
                            s.editor_close_context_menu();
                            s.editor_insert_freeze(5.0);
                        })
                        .build(kit)
                        .key("editor-context-freeze-5")
                        .grow(1.0),
                ),
        )
        .child(
            Button::new(if detached { "Relink audio" } else { "Detach audio" })
                .icon(if detached { &ICON_LINK } else { &ICON_AUDIO })
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State| {
                    s.editor_close_context_menu();
                    if detached {
                        s.editor_relink_audio();
                    } else {
                        s.editor_detach_audio();
                    }
                })
                .build(kit)
                .key("editor-context-detach-audio")
                .w_full(),
        )
        .child(
            Button::new("Delete segment")
                .icon(&ICON_TRASH)
                .variant(ButtonVariant::Danger)
                .control_size(ControlSize::Small)
                .disabled(!can_delete)
                .on_press(move |s: &mut State| {
                    s.editor_close_context_menu();
                    s.editor_select_segment(menu.segment);
                    s.editor_delete_segment();
                })
                .build(kit)
                .key("editor-context-delete")
                .w_full(),
        );
    overlays.push(panel);
}

#[allow(clippy::too_many_arguments)]
fn export_dialog(t: &tok::Theme, kit: &Kit, s: &State, overlays: &mut Vec<El>) {
    let format_index = match s.editor.export_format {
        ExportFormat::Mp4 => 0,
        ExportFormat::Gif => 1,
    };
    let preset_index = match s.editor.export_preset {
        ExportPreset::Exact => 0,
        ExportPreset::Fast => 1,
        ExportPreset::Discord => 2,
    };
    let resolution_index = match s.editor.export_resolution {
        ExportResolution::Source => 0,
        ExportResolution::P2160 => 1,
        ExportResolution::P1440 => 2,
        ExportResolution::P1080 => 3,
        ExportResolution::P720 => 4,
    };
    let fps_index = match s.editor.export_fps {
        ExportFps::Source => 0,
        ExportFps::Fps30 => 1,
        ExportFps::Fps60 => 2,
    };
    let fps_label = |index: usize| ExportFps::ALL[index].label();
    let destination_index = match s.editor.export_destination {
        ExportDestination::Library => 0,
        ExportDestination::ExportsFolder => 1,
    };
    let max_mb_index = match s.editor.export_max_mb {
        50 => 1,
        100 => 2,
        _ => 0,
    };
    let mut body = col().w_full().gap(12.0).child(field(
        t,
        "Format",
        SegmentedControl::new(&["MP4", "GIF"], Some(format_index))
            .label("Export format")
            .width(Some(400.0))
            .on_pick(|s: &mut State, index, _| {
                s.editor.export_format = match index {
                    1 => ExportFormat::Gif,
                    _ => ExportFormat::Mp4,
                };
                if s.editor.export_format != ExportFormat::Mp4 {
                    s.editor.export_destination = ExportDestination::ExportsFolder;
                }
            })
            .build(kit)
            .key("editor-export-format"),
    ));
    match s.editor.export_format {
        ExportFormat::Mp4 => {
            body = body
                .child(field(
                    t,
                    "Preset",
                    SegmentedControl::new(&["Exact", "Fast", "Discord"], Some(preset_index))
                        .label("Export preset")
                        .width(Some(400.0))
                        .on_pick(|s: &mut State, index, _| {
                            s.editor.export_preset = match index {
                                1 => ExportPreset::Fast,
                                2 => ExportPreset::Discord,
                                _ => ExportPreset::Exact,
                            };
                        })
                        .build(kit)
                        .key("editor-export-preset"),
                ))
                .child(
                    text(s.editor.export_preset.hint()).font(TINY).color(t.text_secondary).wrap(),
                );
            if s.editor.export_preset == ExportPreset::Fast {
                body = body.child(
                    text("Fast copies the stream without re-encoding when the edit is a simple trim; otherwise it falls back to an exact export.")
                        .font(TINY)
                        .color(t.text_secondary)
                        .wrap(),
                );
            }
            if s.editor.export_preset == ExportPreset::Discord {
                body = body.child(field(
                    t,
                    "Discord size limit",
                    SegmentedControl::new(&["20 MB", "50 MB", "100 MB"], Some(max_mb_index))
                        .label("Discord size limit")
                        .width(Some(400.0))
                        .on_pick(|s: &mut State, index, _| {
                            s.editor.export_max_mb = match index {
                                1 => 50,
                                2 => 100,
                                _ => 20,
                            };
                        })
                        .build(kit)
                        .key("editor-export-discord-size"),
                ));
            }
            body = body
                .child(field(
                    t,
                    "Resolution",
                    SegmentedControl::new(
                        &["Source", "4K", "1440p", "1080p", "720p"],
                        Some(resolution_index),
                    )
                    .label("Export resolution")
                    .width(Some(460.0))
                    .on_pick(|s: &mut State, index, _| {
                        s.editor.export_resolution =
                            ExportResolution::ALL.get(index).copied().unwrap_or(ExportResolution::Source);
                    })
                    .build(kit)
                    .key("editor-export-resolution"),
                ))
                .child(field(
                    t,
                    "Frame rate",
                    SegmentedControl::new(
                        &[fps_label(0), fps_label(1), fps_label(2)],
                        Some(fps_index),
                    )
                    .label("Export frame rate")
                    .width(Some(400.0))
                    .on_pick(|s: &mut State, index, _| {
                        s.editor.export_fps = ExportFps::ALL.get(index).copied().unwrap_or(ExportFps::Source);
                    })
                    .build(kit)
                    .key("editor-export-fps"),
                ))
                .child(field(
                    t,
                    "Quality",
                    Slider::new("editor-export-quality", f32::from(s.editor.export_quality))
                        .range(0.0..=100.0)
                        .step(5.0)
                        .label("Export quality")
                        .hide_label()
                        .value_text(format!("{}%", s.editor.export_quality))
                        .width(400.0)
                        .on_change(|s: &mut State, value, _| {
                            s.editor.export_quality = value.round().clamp(0.0, 100.0) as u8;
                        })
                        .build(kit),
                ))
                .child(field(
                    t,
                    "Destination",
                    SegmentedControl::new(
                        &["New library clip", "Exports folder"],
                        Some(destination_index),
                    )
                    .label("Export destination")
                    .width(Some(400.0))
                    .on_pick(|s: &mut State, index, _| {
                        s.editor.export_destination = if index == 1 {
                            ExportDestination::ExportsFolder
                        } else {
                            ExportDestination::Library
                        };
                    })
                    .build(kit)
                    .key("editor-export-destination"),
                ))
                .child(text(match s.editor.export_destination {
                    ExportDestination::Library => {
                        "Writes a new MP4 beside the clip and adds it to the Laqtah library. The source clip and its edits stay untouched."
                    }
                    ExportDestination::ExportsFolder => {
                        "Writes an MP4 into an Exports folder beside the source clip. The source clip and its edits stay untouched."
                    }
                })
                .font(TINY)
                .color(t.text_secondary)
                .wrap());
        }
        ExportFormat::Gif => {
            body = body
                .child(field(
                    t,
                    "Resolution",
                    SegmentedControl::new(
                        &["Source", "4K", "1440p", "1080p", "720p"],
                        Some(resolution_index),
                    )
                    .label("Export resolution")
                    .width(Some(460.0))
                    .on_pick(|s: &mut State, index, _| {
                        s.editor.export_resolution =
                            ExportResolution::ALL.get(index).copied().unwrap_or(ExportResolution::Source);
                    })
                    .build(kit)
                    .key("editor-export-resolution"),
                ))
                .child(
                    text("Animated GIF at 15 fps without audio, written to an Exports folder beside the source clip.")
                        .font(TINY)
                        .color(t.text_secondary)
                        .wrap(),
                );
        }
    }
    if let Some(error) = &s.export_error {
        body = body.child(
            text(format!("Export failed: {error}"))
                .font(CAPTION)
                .color(tok::accent(2, true))
                .wrap(),
        );
    }
    if s.exporting {
        let progress = s.export_progress.unwrap_or(0.0).clamp(0.0, 1.0) as f32;
        body = body.child(
            col().w_full().gap(6.0).child(
                Progress::new(Some(progress))
                    .label("Encoding edited clip")
                    .show_value()
                    .build(kit)
                    .key("editor-export-progress"),
            ),
        );
    }
    let cancel = if s.exporting {
        Button::new("Cancel export")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(State::editor_cancel_export)
            .build(kit)
            .key("editor-export-cancel")
    } else {
        Button::new("Cancel")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(State::editor_close_export)
            .build(kit)
            .key("editor-export-cancel")
    };
    let footer = row().gap(8.0).center_y().child(cancel).child(
        Button::new(if s.exporting { "Exporting…" } else { "Export" })
            .icon(&ICON_EXPORT)
            .variant(ButtonVariant::Contrast)
            .control_size(ControlSize::Small)
            .disabled(s.exporting || !s.can_export())
            .on_press(|s: &mut State, tx: &mut rune::Tx| s.editor_start_export(tx))
            .build(kit)
            .key("editor-export-confirm"),
    );
    Dialog::new("editor-export-dialog", "Export clip")
        .description("Choose how the edited timeline is written.")
        .width(460.0)
        .fit()
        .open(true)
        .close_button(!s.exporting)
        .close_disabled(s.exporting)
        .on_close(State::editor_close_export)
        .footer(footer)
        .child(body)
        .build(kit, overlays);
}
