//! Real offscreen GPU pixels, never a screenshot of the user's desktop.
use super::{assets::AppAssets, App, AppRef};
use crate::core::contract::{ClipSummary, PreparedClip, Reply};
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{
    px, size, AppContext as _, Bounds, HeadlessAppContext, RenderImage, Rgba, WindowBounds, WindowOptions,
};
use std::sync::Arc;

#[test]
fn gallery_loads_local_thumbnail_pixels() {
    let root = std::env::temp_dir().join(crate::core::library::new_clip_id());
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("cover with spaces — 游戏.png");
    // A distinctive raster fixture; these colors are media data, not UI styling.
    image::RgbaImage::from_pixel(320, 180, image::Rgba([32, 160, 96, 255]))
        .save(&path)
        .unwrap();
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(AppAssets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        Theme::change(ThemeMode::Dark, None, cx);
    });
    let (handle, _app) = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Default::default(),
                    size: size(px(1280.), px(800.)),
                })),
                focus: false,
                show: false,
                ..Default::default()
            },
            cx,
            |window, cx| {
                let app = cx.new(|cx| {
                    let mut app = App::new();
                    app.focus = Some(cx.focus_handle());
                    app.build_page_state(window, cx);
                    app.clips = (0..6).map(|ix| ClipSummary {
                        clip_id: format!("pixels-{ix}"),
                        path: format!("/recordings/Replay {ix}.mp4"),
                        created_at_unix: 1793020000 + ix,
                        duration_seconds: 30., width: 1920, height: 1080, fps: 60,
                        audio_labels: vec!["Game".into(), "Microphone".into()],
                        game: Some("Hollow Knight".into()), favorite: false,
                    }).collect();
                    for clip in &app.clips {
                        app.thumbnails.insert(clip.clip_id.clone(), path.to_string_lossy().into());
                    }
                    app
                });
                cx.set_global(AppRef(app.downgrade()));
                app
            },
        ).unwrap()
    });
    for _ in 0..10 {
        cx.update_window(handle, |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        }).unwrap();
        cx.run_until_parked();
    }
    for (mode, name) in [(ThemeMode::Dark, "gallery-dark"), (ThemeMode::Light, "gallery-light")] {
        cx.update(|cx| Theme::change(mode, None, cx));
        let (bounds, scale, foreground) = cx.update_window(handle, |_, window, cx| {
            use gpui_kit::component::ActiveTheme as _;
            window.refresh();
            window.draw(cx).clear(cx);
            let id = "duration-pixels-5".to_owned().into();
            let bounds = gpui_kit::base::test_support::find(window, &[], &id).unwrap().bounds();
            (bounds, window.scale_factor(), Rgba::from(cx.theme().foreground))
        }).unwrap();
        let pixels = cx.capture_screenshot(handle).unwrap();
        dump(&pixels, name);
        let media_pixels = pixels.pixels().filter(|pixel| {
            pixel[1] > 130 && pixel[0] < 70 && pixel[2] < 120
        }).count();
        assert!(media_pixels > 20_000, "local PNG was not painted: {media_pixels} media pixels");
        let expected = [foreground.r, foreground.g, foreground.b].map(|color| (color * 255.).round() as i32);
        let ink = ((bounds.top().as_f32() * scale) as u32..(bounds.bottom().as_f32() * scale) as u32)
            .flat_map(|y| ((bounds.left().as_f32() * scale) as u32..(bounds.right().as_f32() * scale) as u32)
                .map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let pixel = pixels.get_pixel(x, y);
                (0..3).all(|channel| (i32::from(pixel[channel]) - expected[channel]).abs() < 12)
            }).count();
        assert!(ink > 10, "duration has no contrasting text in {mode:?}: {ink} pixels");
    }
    std::fs::remove_dir_all(root).unwrap();
}

fn dump(pixels: &image::RgbaImage, name: &str) {
    if let Some(dir) = std::env::var_os("CLIP_RENDERING_DUMP_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        pixels.save(std::path::Path::new(&dir).join(format!("{name}.png"))).unwrap();
    }
}

#[test]
fn viewer_video_and_transport_fit_both_themes_minimum_size_and_zoom() {
    let root = std::env::temp_dir().join(crate::core::library::new_clip_id());
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("Viewer fixture.mp4");
    let output = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=30:d=1.2",
            "-an", "-c:v", "libx264", "-threads", "2", "-preset", "ultrafast", "-n"])
        .arg(&path).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let picture = crate::core::playback::decode_frame("ffmpeg", &path, 0.0).unwrap();
    let image = Arc::new(RenderImage::new(vec![image::Frame::new(
        image::RgbaImage::from_raw(picture.width, picture.height, picture.bgra).unwrap(),
    )]));
    for (mode, font_size, width, height, name) in [
        (ThemeMode::Dark, 16., 1280., 800., "viewer-dark"),
        (ThemeMode::Light, 16., 960., 600., "viewer-light-minimum"),
        (ThemeMode::Dark, 20., 960., 600., "viewer-dark-zoom"),
    ] {
        let mut cx = HeadlessAppContext::with_platform(
            gpui_kit::platform::current_platform(true).text_system(), Arc::new(AppAssets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            super::viewer::init(cx);
            Theme::change(mode, None, cx);
            Theme::update(cx, |theme| theme.font_size = px(font_size));
        });
        let (handle, app) = cx.update(|cx| gpui_kit::open_window(WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds { origin: Default::default(),
                size: size(px(width), px(height)) })), show: false, focus: false, ..Default::default()
        }, cx, |window, cx| {
            let app = cx.new(|cx| {
                let mut app = App::new();
                app.focus = Some(cx.focus_handle());
                app.build_page_state(window, cx);
                app.clip_destination = super::View::Viewer;
                app.apply_reply(Reply::ClipPrepared { clip: PreparedClip {
                    clip_id: "viewer-pixels".into(), path: path.to_string_lossy().into(),
                    duration_seconds: 1.2, width: 320, height: 180, tracks: vec![],
                }});
                app.init_preview(cx);
                app.editor.as_mut().unwrap().image = Some(image.clone());
                app
            });
            cx.set_global(AppRef(app.downgrade()));
            app
        }).unwrap());
        cx.update_window(handle, |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
            for name in ["viewer-stage", "viewer-seek", "viewer-volume", "viewer-play", "viewer-edit", "viewer-mute"] {
                let id = name.to_owned().into();
                let target = gpui_kit::base::test_support::find(window, &[], &id).unwrap();
                let bounds = target.bounds();
                assert!(target.visible(), "{name} is not visible at {font_size}px");
                assert!(bounds.left() >= px(0.) && bounds.right() <= px(width), "{name} left the window: {bounds:?}");
                assert!(bounds.top() >= px(0.) && bounds.bottom() <= px(height), "{name} left the window: {bounds:?}");
            }
        }).unwrap();
        let pixels = cx.capture_screenshot(handle).unwrap();
        dump(&pixels, name);
        assert!(pixels.pixels().filter(|pixel| {
            pixel[0].abs_diff(pixel[1]) > 50 || pixel[1].abs_diff(pixel[2]) > 50
        }).count() > 10_000, "video frame was not painted at {font_size}px");
        app.update(&mut cx, |app, _| app.close_editor());
    }
    std::fs::remove_dir_all(root).unwrap();
}
