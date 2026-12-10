//! Production gallery/viewer interactions against a private protocol fixture and silent video.
use super::*;
use crate::core::contract::{Command, PreparedClip, Reply, CONTRACT_VERSION};
use crate::ui::View;
use gpui_kit::{
    InputEvent, KeyDownEvent, KeyUpEvent, Keystroke, MouseButton, MouseDownEvent, MouseUpEvent,
};
use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixListener,
    path::PathBuf,
    sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex},
    time::Duration,
};

struct Fixture {
    root: PathBuf,
    clip: ClipSummary,
    calls: Arc<Mutex<Vec<Command>>>,
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
    environment: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(crate::core::library::new_clip_id());
        let runtime = root.join("runtime");
        crate::core::config::Paths::create_private_dir(&runtime).unwrap();
        let path = root.join("silent clip — 游戏.mp4");
        let output = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-nostdin", "-f", "lavfi", "-i", "testsrc2=s=160x90:r=10:d=12",
                "-an", "-c:v", "libx264", "-threads", "2", "-preset", "ultrafast", "-n"])
            .arg(&path).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let mut clip = clip("viewer-fixture", Some("Hollow Knight"), 1793020000);
        clip.path = path.to_string_lossy().into();
        clip.duration_seconds = 12.0;
        clip.width = 160;
        clip.height = 90;
        let prepared = PreparedClip { clip_id: clip.clip_id.clone(), path: clip.path.clone(),
            duration_seconds: 12.0, width: 160, height: 90, tracks: vec![] };
        let listener = UnixListener::bind(runtime.join("controller.sock")).unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let received = calls.clone();
        let listed = clip.clone();
        let worker = std::thread::spawn(move || {
            while !stopping.load(Ordering::SeqCst) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(2));
                    continue;
                };
                stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut line = String::new();
                if BufReader::new(stream.try_clone().unwrap()).read_line(&mut line).is_err() { continue; }
                let command: Command = serde_json::from_str(&line).unwrap();
                let reply = match &command {
                    Command::OpenClip { .. } => Reply::ClipPrepared { clip: prepared.clone() },
                    Command::ListClips => Reply::Clips { clips: vec![listed.clone()] },
                    Command::ClipShots { clip_id } => Reply::Shots { clip_id: clip_id.clone(), paths: vec![] },
                    _ => Reply::Error { message: "Unsupported private fixture command".into() },
                };
                received.lock().unwrap().push(command);
                let mut wire = serde_json::to_value(reply).unwrap();
                wire["contract_version"] = serde_json::json!(CONTRACT_VERSION);
                let _ = writeln!(stream, "{wire}");
            }
        });
        let mut environment = Vec::new();
        for (name, value) in [("CLIP_RUNTIME_DIR", runtime), ("CLIP_CONFIG_DIR", root.join("config"))] {
            environment.push((name, std::env::var_os(name)));
            std::env::set_var(name, value);
        }
        Self { root, clip, calls, stop, worker: Some(worker), environment }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() { worker.join().unwrap(); }
        for (name, old) in &self.environment {
            if let Some(value) = old { std::env::set_var(name, value); } else { std::env::remove_var(name); }
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn click(window: &mut Window, id: &str, cx: &mut GpuiApp) {
    render_window(window, cx);
    let target = snapshot(window, id);
    assert!(target.visible(), "{id} is not visible: {:?}", target.bounds());
    click_at(window, target.bounds().center(), cx);
}

fn click_at(window: &mut Window, position: Point<Pixels>, cx: &mut GpuiApp) {
    window.dispatch_event(MouseDownEvent { button: MouseButton::Left, position,
        modifiers: Default::default(), click_count: 1, first_mouse: false }.to_platform_input(), cx);
    window.dispatch_event(MouseUpEvent { button: MouseButton::Left, position,
        modifiers: Default::default(), click_count: 1 }.to_platform_input(), cx);
    render_window(window, cx);
}

fn press(window: &mut Window, key: &str, cx: &mut GpuiApp) {
    let keystroke = Keystroke::parse(key).unwrap();
    window.dispatch_event(KeyDownEvent { keystroke: keystroke.clone(), is_held: false,
        prefer_character_input: false }.to_platform_input(), cx);
    window.dispatch_event(KeyUpEvent { keystroke }.to_platform_input(), cx);
    render_window(window, cx);
}

#[gpui_kit::test]
fn thumbnail_opens_a_controllable_viewer_and_escape_releases_the_player(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    setup(cx);
    let (window, app) = open_window(cx, Some(size(px(960.), px(600.))), new_app);
    app.update(cx, |app, _| app.clips = vec![fixture.clip.clone()]);
    cx.update_window(window.into(), |_, window, cx| click(window, "preview-viewer-fixture", cx)).unwrap();
    cx.run_until_parked();
    app.read_with(cx, |app, _| {
        assert_eq!(app.view, View::Viewer);
        assert!(app.editor.as_ref().unwrap().player.is_some());
        assert!(!app.editor.as_ref().unwrap().playing, "opening must not autoplay audio");
    });
    cx.update_window(window.into(), |_, window, cx| {
        click(window, "viewer-play", cx);
        app.read_with(cx, |app, _| assert!(app.editor.as_ref().unwrap().playing));
        press(window, "space", cx);
        app.read_with(cx, |app, _| assert!(!app.editor.as_ref().unwrap().playing));
        press(window, "right", cx);
        app.read_with(cx, |app, _| assert!((app.editor.as_ref().unwrap().playhead - 5.0).abs() < 0.1));
        press(window, "m", cx);
        app.read_with(cx, |app, _| assert!(app.editor.as_ref().unwrap().muted));
        click(window, "viewer-mute", cx);
        click(window, "viewer-volume", cx);
        let stage = snapshot(window, "viewer-stage").bounds();
        let play = snapshot(window, "viewer-play").bounds();
        assert!(stage.size.height > px(200.), "the video lost its stage: {stage:?}");
        assert!(play.bottom() < px(580.), "transport left the minimum window: {play:?}");
    }).unwrap();
    cx.run_until_parked();
    app.read_with(cx, |app, _| {
        let editor = app.editor.as_ref().unwrap();
        assert!(!editor.muted);
        assert!((editor.volume - 0.5).abs() < 0.1, "volume was {}", editor.volume);
        assert!(!editor.dirty, "viewing changed the edit model");
    });
    cx.update_window(window.into(), |_, window, cx| press(window, "escape", cx)).unwrap();
    cx.run_until_parked();
    app.read_with(cx, |app, _| {
        assert_eq!(app.view, View::Clips);
        assert!(app.editor.is_none(), "dismissal retained the decoder");
    });
    assert!(!fixture.root.join("config/edits").exists(), "readonly viewing wrote edits");
}

#[gpui_kit::test]
fn leaving_before_preparation_finishes_does_not_reopen_the_viewer(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    setup(cx);
    let (window, app) = open_window(cx, Some(size(px(960.), px(600.))), new_app);
    app.update(cx, |app, _| app.clips = vec![fixture.clip.clone()]);
    cx.update_window(window.into(), |_, window, cx| {
        click(window, "preview-viewer-fixture", cx);
        press(window, "escape", cx);
    }).unwrap();
    cx.run_until_parked();
    app.read_with(cx, |app, _| {
        assert_eq!(app.view, View::Clips);
        assert!(app.editor.is_none());
        assert!(!app.pending.contains("prepare"));
    });
    assert!(fixture.calls.lock().unwrap().iter().any(|call| matches!(call, Command::OpenClip { .. })));
}

#[gpui_kit::test]
fn selection_does_not_open_video_and_edit_is_an_explicit_viewer_action(cx: &mut TestAppContext) {
    let fixture = Fixture::new();
    setup(cx);
    let (window, app) = open_window(cx, Some(size(px(1280.), px(800.))), new_app);
    app.update(cx, |app, _| app.clips = vec![fixture.clip.clone()]);
    cx.update_window(window.into(), |_, window, cx| {
        click(window, "select-mode", cx);
        click(window, "preview-viewer-fixture", cx);
        app.read_with(cx, |app, _| {
            assert_eq!(app.view, View::Clips);
            assert!(app.selected.contains("viewer-fixture"));
            assert!(!app.pending.contains("prepare"));
        });
        click(window, "select-mode", cx);
        click(window, "open-viewer-fixture", cx);
    }).unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| click(window, "viewer-edit", cx)).unwrap();
    app.read_with(cx, |app, _| {
        assert_eq!(app.view, View::Editor);
        assert!(app.editor.as_ref().unwrap().trim_control.is_some());
    });
    cx.update_window(window.into(), |_, window, cx| click(window, "back", cx)).unwrap();
    cx.run_until_parked();
    app.read_with(cx, |app, _| assert!(app.editor.is_none()));
}
