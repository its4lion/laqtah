//! UI integration tests: the layout is asserted through resolved element bounds
//! rendered in the kit's headless test window. Nothing here touches the desktop,
//! the recorder or a capture session; the interface is driven directly.
//!
//! `#[gpui_kit::test]` is GPUI's own test attribute reached through the umbrella
//! crate; the observation registry comes from `gpui_base::test_support`, both
//! enabled on their layers instead of the kit's umbrella feature. These tests
//! import by name — a `use gpui_kit::*` glob would bring in the same `test`
//! attribute and shadow the built-in `#[test]` that its expansion relies on.

#[path = "viewer_tests.rs"]
mod viewer;

use super::App;
use crate::core::contract::ClipSummary;
use gpui_kit::base::test_support::ElementSnapshot;
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{
    base::Root, px, size, App as GpuiApp, AppContext as _, Bounds, ElementId, Entity, Pixels,
    Point, Render, Size, TestAppContext, Window, WindowBounds, WindowHandle, WindowOptions,
};

/// One library entry for the tile tests (never a clip that exists on disk).
fn clip(clip_id: &str, game: Option<&str>, created_at_unix: u64) -> ClipSummary {
    ClipSummary {
        clip_id: clip_id.to_owned(),
        path: String::new(),
        created_at_unix,
        duration_seconds: 30.0,
        width: 1920,
        height: 1080,
        fps: 60,
        audio_labels: Vec::new(),
        game: game.map(str::to_owned),
        favorite: false,
    }
}

/// Six clips across three games.
fn fixture_clips() -> Vec<ClipSummary> {
    let games = ["Hollow Knight", "Stardew Valley", "Hades"];
    (0..6)
        .map(|index| {
            clip(&format!("clip-{index}"), Some(games[index % games.len()]), 1000 + index as u64)
        })
        .collect()
}

/// The component layers and the theme exist before the first frame, exactly like
/// in `run`.
fn setup(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        super::viewer::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);
    });
}

/// Copies the kit's window fixture: the production `open_window`, which wraps the
/// view in the base `Root`, at deterministic bounds.
fn open_window<V: Render>(
    cx: &mut TestAppContext,
    window_size: Option<Size<Pixels>>,
    build: impl FnOnce(&mut Window, &mut GpuiApp) -> Entity<V>,
) -> (WindowHandle<Root>, Entity<V>) {
    let window_bounds =
        window_size.map(|size| WindowBounds::Windowed(Bounds { origin: Point::default(), size }));
    let (window, app_view) = cx.update(|cx| {
        gpui_kit::open_window(WindowOptions { window_bounds, ..Default::default() }, cx, build)
            .expect("open test window")
    });
    (window.downcast::<Root>().expect("the base Root"), app_view)
}

/// Builds the interface the way `run` does: the view exists, then the page
/// controls are constructed before the first frame. No controller request is
/// made, so the tests never touch the recorder's socket.
fn new_app(window: &mut Window, cx: &mut GpuiApp) -> Entity<App> {
    let app_view = cx.new(|cx| {
        let mut view = App::new();
        view.focus = Some(cx.focus_handle());
        view
    });
    if let Some(focus) = app_view.read(cx).focus.clone() {
        focus.focus(window, cx);
    }
    app_view.update(cx, |view, cx| view.build_page_state(window, cx));
    cx.set_global(super::AppRef(app_view.downgrade()));
    app_view
}

/// Renders one complete frame of the window, the way the kit's `render_frame`
/// does: a refresh for external changes and a full draw.
fn render_window(window: &mut Window, cx: &mut GpuiApp) {
    window.refresh();
    window.draw(cx).clear(cx);
}

/// Finds the observed element by its id, or names what is registered instead.
fn snapshot(window: &Window, id: &str) -> ElementSnapshot {
    let element_id: ElementId = id.to_owned().into();
    gpui_kit::base::test_support::find(window, &[], &element_id).unwrap_or_else(|| {
        panic!(
            "missing observed element {element_id:?}. Check the id, the observation, and the completed frame: registered ids = {}",
            registered_names(window)
        )
    })
}

/// The observed ids on this window, for diagnostics only.
fn registered_names(window: &Window) -> String {
    let mut names: Vec<String> = gpui_kit::base::test_support::snapshots(window)
        .iter()
        .filter_map(|entry| entry.path().last().map(|last| format!("{last:?}")))
        .collect();
    names.sort();
    names.dedup();
    names.join(", ")
}

/// The clips page at a fixed window size with the fixture library loaded.
fn clips_page(
    cx: &mut TestAppContext,
    window_size: Size<Pixels>,
) -> (WindowHandle<Root>, Entity<App>) {
    setup(cx);
    let (window, app_view) = open_window(cx, Some(window_size), new_app);
    app_view.update(cx, |app_view, _| app_view.clips = fixture_clips());
    (window, app_view)
}

#[gpui_kit::test]
fn the_clips_page_keeps_the_filters_on_one_line(cx: &mut TestAppContext) {
    let (window, _app_view) = clips_page(cx, size(px(1280.), px(800.)));
    cx.update_window(window.into(), |_, window: &mut Window, cx: &mut GpuiApp| {
        render_window(window, cx);

        let game = snapshot(window, "filter-game").bounds();
        let date = snapshot(window, "filter-date").bounds();
        let sort = snapshot(window, "filter-sort").bounds();
        // One line means one common origin level, and the controls keep the
        // reading order of the interface.
        assert_eq!(game.origin.y, date.origin.y, "filters left the row: {game:?} {date:?}");
        assert_eq!(date.origin.y, sort.origin.y, "filters left the row: {date:?} {sort:?}");
        assert!(game.origin.x < date.origin.x);
        assert!(date.origin.x < sort.origin.x);
        assert!(game.size.width > Pixels::ZERO);
        assert!(date.size.width > Pixels::ZERO);
        assert!(sort.size.width > Pixels::ZERO);
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_filters_stay_on_one_line_at_the_window_minimum(cx: &mut TestAppContext) {
    let (window, _app_view) = clips_page(cx, size(px(960.), px(600.)));
    cx.update_window(window.into(), |_, window: &mut Window, cx: &mut GpuiApp| {
        render_window(window, cx);

        let game = snapshot(window, "filter-game").bounds();
        let date = snapshot(window, "filter-date").bounds();
        let sort = snapshot(window, "filter-sort").bounds();
        assert_eq!(game.origin.y, date.origin.y, "filters left the row: {game:?} {date:?}");
        assert_eq!(date.origin.y, sort.origin.y, "filters left the row: {date:?} {sort:?}");
        assert!(game.origin.x < sort.origin.x);
        assert!(sort.size.width > Pixels::ZERO);
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_tiles_wrap_into_rows_within_their_bounds(cx: &mut TestAppContext) {
    let (window, _app_view) = clips_page(cx, size(px(1280.), px(800.)));
    cx.update_window(window.into(), |_, window: &mut Window, cx: &mut GpuiApp| {
        render_window(window, cx);

        let mut tiles = Vec::new();
        for index in 0..6 {
            let id: ElementId = format!("tile-clip-{index}").into();
            if let Some(element) = gpui_kit::base::test_support::find(window, &[], &id) {
                tiles.push(element.bounds());
            }
        }
        assert_eq!(tiles.len(), 6, "all six tiles must be on the page");

        // Every tile keeps its slot: the grid's minimum and the grow's maximum,
        // with a small rounding margin on both sides.
        for bounds in &tiles {
            assert!(bounds.size.width >= px(240.0), "tile too narrow: {bounds:?}");
            assert!(bounds.size.width <= px(328.0), "tile too wide: {bounds:?}");
        }

        // Ordered like the interface reads them: row by row, left to right.
        tiles.sort_by_key(|bounds| {
            (
                (bounds.origin.y.as_f32() * 1000.0).round() as i64,
                (bounds.origin.x.as_f32() * 1000.0).round() as i64,
            )
        });
        let mut rows = 1;
        for pair in tiles.windows(2) {
            if pair[1].origin.y - pair[0].origin.y > px(2.0) {
                rows += 1;
            }
        }
        assert!(rows >= 2, "the tiles must wrap into rows, not shrink onto one line");

        for pair in tiles.windows(2) {
            let (first, second) = (&pair[0], &pair[1]);
            if second.origin.y - first.origin.y > px(2.0) {
                assert!(first.origin.y < second.origin.y, "rows descend");
            } else {
                assert!(first.origin.x < second.origin.x, "tiles in a row flow left to right");
            }
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_status_bar_sits_at_the_bottom_of_the_window(cx: &mut TestAppContext) {
    let (window, _app_view) = clips_page(cx, size(px(1280.), px(800.)));
    cx.update_window(window.into(), |_, window: &mut Window, cx: &mut GpuiApp| {
        render_window(window, cx);

        let status_bar = snapshot(window, "status-bar").bounds();
        assert!(snapshot(window, "status-bar").visible());
        assert!(status_bar.bottom() > px(780.0), "the status bar left the bottom edge");
        assert!(status_bar.size.height > Pixels::ZERO);
    })
    .unwrap();
}

/// The icon rail holds the lane the kit collapses to, the panel starts after it,
/// and the whole column runs from the titlebar to the window bottom.
#[gpui_kit::test]
fn the_icon_rail_keeps_its_lane_beside_the_main_panel(cx: &mut TestAppContext) {
    let (window, _app_view) = clips_page(cx, size(px(1280.), px(800.)));
    cx.update_window(window.into(), |_, window: &mut Window, cx: &mut GpuiApp| {
        render_window(window, cx);

        let rail = snapshot(window, "nav-rail").bounds();
        let main = snapshot(window, "main-panel").bounds();
        let status_bar = snapshot(window, "status-bar").bounds();

        // The kit collapses an icon sidebar to its own narrow lane; it must neither
        // vanish nor grow into the page.
        assert!(
            rail.size.width >= px(47.0) && rail.size.width <= px(49.0),
            "the rail left the icon lane: {rail:?}"
        );
        assert!(
            main.origin.x >= rail.origin.x + rail.size.width,
            "the panel overlaps the rail: {main:?} {rail:?}"
        );
        assert_eq!(
            rail.origin.y, main.origin.y,
            "rail and panel left the shared row: {rail:?} {main:?}"
        );
        assert!(
            (rail.bottom().as_f32() - status_bar.bottom().as_f32()).abs() <= 2.0,
            "the rail does not run to the window bottom: {rail:?} {status_bar:?}"
        );
        assert!(
            (main.right().as_f32() - 1280.0).abs() <= 2.0,
            "the panel left its lane at the window edge: {main:?}"
        );
    })
    .unwrap();
}

/// The titlebar's arrows walk the visit trail: back returns to the earlier view,
/// forward returns from it, and both stop at the ends. Moving to the view already
/// shown records nothing new.
#[gpui_kit::test]
fn the_titlebar_arrows_walk_the_visit_trail(cx: &mut TestAppContext) {
    use super::View;
    setup(cx);
    let (_, app_view) = open_window(cx, Some(size(px(1280.), px(800.))), new_app);
    app_view.update(cx, |app, cx| {
        assert_eq!(app.view, View::Clips);
        assert!(!app.can_back() && !app.can_forward(), "a fresh page has no history");

        app.show(View::Settings, cx);
        app.show(View::Clips, cx);
        app.show(View::Settings, cx);
        assert_eq!(app.view, View::Settings);
        assert!(app.can_back() && !app.can_forward());

        app.nav_back(cx);
        assert_eq!(app.view, View::Clips);
        app.nav_back(cx);
        assert_eq!(app.view, View::Settings);
        assert!(app.can_back() && app.can_forward());

        app.nav_back(cx);
        assert_eq!(app.view, View::Clips);
        assert!(!app.can_back() && app.can_forward(), "the trail has a beginning");

        app.nav_forward(cx);
        assert_eq!(app.view, View::Settings);
        app.nav_forward(cx);
        assert_eq!(app.view, View::Clips);
        app.nav_forward(cx);
        assert_eq!(app.view, View::Settings);
        assert!(!app.can_forward() && app.can_back(), "the trail has an end");

        // Re-showing the same view does not grow the trail.
        app.show(View::Settings, cx);
        assert!(!app.can_forward() && app.can_back());
    });
}

#[gpui_kit::test]
fn audio_settings_allow_seven_sources_and_lock_changes_during_capture(cx: &mut TestAppContext) {
    use crate::core::contract::{
        AudioSource, AudioSourceKind, Capabilities, CaptureState, CaptureStatus,
    };
    use gpui_kit::{
        InputEvent, KeyDownEvent, KeyUpEvent, Keystroke, MouseButton, MouseDownEvent, MouseUpEvent,
    };
    struct ConfigGuard {
        old: Option<std::ffi::OsString>,
        root: std::path::PathBuf,
    }
    impl Drop for ConfigGuard {
        fn drop(&mut self) {
            if let Some(old) = &self.old {
                std::env::set_var("CLIP_CONFIG_DIR", old);
            } else {
                std::env::remove_var("CLIP_CONFIG_DIR");
            }
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
    let root = std::env::temp_dir().join(crate::core::library::new_clip_id());
    let _config = ConfigGuard { old: std::env::var_os("CLIP_CONFIG_DIR"), root: root.clone() };
    std::env::set_var("CLIP_CONFIG_DIR", &root);
    setup(cx);
    let (window, app) = open_window(cx, Some(size(px(1280.), px(1000.))), new_app);
    app.update(cx, |app, _| {
        app.view = super::View::Settings;
        app.capabilities = Some(Capabilities {
            audio_sources: (0..7)
                .map(|ix| AudioSource {
                    id: format!("app:source-{ix}"),
                    label: format!("Source {ix}"),
                    kind: AudioSourceKind::Application,
                })
                .collect(),
            tested_audio_tracks: 7,
            ..Default::default()
        });
    });
    let click = |cx: &mut TestAppContext, label: Option<&str>, id: Option<&str>| {
        cx.update_window(window.into(), |_, window, cx| {
            render_window(window, cx);
            let target = if let Some(id) = id {
                snapshot(window, id)
            } else {
                gpui_kit::base::test_support::snapshots(window)
                    .into_iter()
                    .find(|item| item.label() == label)
                    .unwrap_or_else(|| {
                        panic!("Missing label {label:?}: {}", registered_names(window))
                    })
            };
            assert!(target.visible());
            let position = target.bounds().center();
            window.dispatch_event(
                MouseDownEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers: Default::default(),
                    click_count: 1,
                    first_mouse: false,
                }
                .to_platform_input(),
                cx,
            );
            window.dispatch_event(
                MouseUpEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers: Default::default(),
                    click_count: 1,
                }
                .to_platform_input(),
                cx,
            );
            render_window(window, cx);
        })
        .unwrap();
    };
    // With no capture/quality fixtures, Audio is the first nonempty settings page.
    for ix in 0..7 {
        click(cx, None, Some(&format!("app:source-{ix}")));
    }
    app.read_with(cx, |app, _| assert_eq!(app.audio_source_ids.len(), 7));
    click(cx, None, Some("audio-mix-first"));
    app.read_with(cx, |app, _| assert!(app.audio_mix_first));
    // Kit checkboxes intentionally preserve focus on pointer clicks; reach it through Tab.
    let press = |cx: &mut TestAppContext, key: &str| {
        cx.update_window(window.into(), |_, window, cx| {
            let keystroke = Keystroke::parse(key).unwrap();
            window.dispatch_event(
                KeyDownEvent {
                    keystroke: keystroke.clone(),
                    is_held: false,
                    prefer_character_input: false,
                }
                .to_platform_input(),
                cx,
            );
            render_window(window, cx);
            window.dispatch_event(KeyUpEvent { keystroke }.to_platform_input(), cx);
            render_window(window, cx);
        })
        .unwrap();
    };
    let mut focused = false;
    for _ in 0..64 {
        press(cx, "tab");
        focused = cx
            .update_window(window.into(), |_, window, cx| {
                render_window(window, cx);
                snapshot(window, "audio-mix-first").focused() == Some(true)
            })
            .unwrap();
        if focused {
            break;
        }
    }
    assert!(focused, "the mix toggle is not keyboard reachable");
    press(cx, "space");
    app.read_with(cx, |app, _| {
        assert!(!app.audio_mix_first, "keyboard toggle did not reach the owner")
    });
    press(cx, "space");
    let persisted: crate::core::settings::StoredSettings =
        crate::core::storage::read_json(&root.join("settings.json")).unwrap();
    assert!(persisted.audio_mix_first);
    assert_eq!(persisted.audio_source_ids.len(), 7);
    app.update(cx, |app, _| {
        app.state = Some(CaptureState {
            status: CaptureStatus::Filling,
            settings: None,
            buffer_seconds: 45,
            available_seconds_estimate: 1,
            started_at_unix: None,
            last_saved: None,
            error: None,
            detected_game: None,
        })
    });
    cx.update_window(window.into(), |_, window, cx| {
        render_window(window, cx);
        assert_eq!(snapshot(window, "audio-mix-first").disabled(), Some(true));
        assert_eq!(snapshot(window, "app:source-6").disabled(), Some(true));
    })
    .unwrap();
    click(cx, None, Some("audio-mix-first"));
    app.read_with(cx, |app, _| assert!(app.audio_mix_first, "disabled toggle changed the layout"));
}
