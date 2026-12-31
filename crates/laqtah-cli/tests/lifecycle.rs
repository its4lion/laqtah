#![cfg(unix)]

//! Lifecycle regression fixtures: no graphical session, real capture, or audible output.
//! The protocol-speaking helpers below stand in for GSR/FFmpeg, not media validation.
#[path = "support/desktop.rs"]
mod desktop;
use laqtah_client::client::ControllerClient;
use laqtah_contract::{
    CaptureStatus, ClipMetadata, Command, EditModel, RecordingChange, Reply, SaveRequest,
};
use laqtah_media::library::{Library, new_clip_id};
use laqtah_storage::config::Paths;
use laqtah_storage::storage;
use std::{
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Write},
    os::{
        fd::AsRawFd,
        unix::{fs::OpenOptionsExt, net::UnixListener},
    },
    path::{Path, PathBuf},
    process::{Child, Command as Process, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

struct Fixture {
    root: PathBuf,
    controller: Child,
    socket: PathBuf,
    original: PathBuf,
    clip_id: String,
}
impl Fixture {
    fn new() -> Self {
        Self::with_desktop(None)
    }

    fn with_desktop(bus: Option<&str>) -> Self {
        let root = std::env::temp_dir().join(new_clip_id());
        let runtime = root.join("runtime");
        Paths::create_private_dir(&runtime).unwrap();
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        executable(&bin.join("gpu-screen-recorder"), RECORDER);
        executable(&bin.join("ffmpeg"), EXPORTER);
        executable(&bin.join("ffprobe"), PROBE);
        executable(&bin.join("pactl"), "#!/usr/bin/python3\n");
        let library = Library::new(root.join("Videos"));
        let source = root.join("original.mp4");
        std::fs::write(&source, b"immutable original fixture").unwrap();
        let clip_id = new_clip_id();
        let original = library
            .adopt(
                &source,
                None,
                ClipMetadata {
                    clip_id: clip_id.clone(),
                    contract_version: 3,
                    created_at_unix: 1,
                    duration_seconds: 8.0,
                    width: 1280,
                    height: 720,
                    fps: 30,
                    video_stream_index: 0,
                    audio_tracks: vec![],
                    game: None,
                },
            )
            .unwrap()
            .path
            .into();
        let mut config = laqtah_storage::config_file::FileConfig::default();
        config.capture.target_id = "fixture-monitor".into();
        laqtah_storage::config_file::save_to(&config, &root.join("config")).unwrap();
        storage::write_json(
            &root.join("state/laqtah/state.json"),
            &laqtah_storage::state::RuntimeState { resume: false, ..Default::default() },
        )
        .unwrap();
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
        let mut command = Process::new(env!("CARGO_BIN_EXE_laqtah"));
        command
            .args(["controller", "run"])
            .env("LAQTAH_RUNTIME_DIR", &runtime)
            .env("LAQTAH_CONFIG_DIR", root.join("config"))
            .env("LAQTAH_LIBRARY", library.root())
            .env("LAQTAH_FIXTURE", &root)
            .env("LAQTAH_TEST_MODE", "1")
            .env("XDG_STATE_HOME", root.join("state"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("PATH", path)
            .stdout(Stdio::null())
            .stderr(
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(root.join("controller.log"))
                    .unwrap(),
            );
        if let Some(address) = bus {
            command.env_remove("LAQTAH_TEST_MODE").env("DBUS_SESSION_BUS_ADDRESS", address);
        }
        let controller = command.spawn().unwrap();
        let socket = runtime.join("controller.sock");
        let fixture = Self { root, controller, socket, original, clip_id };
        wait_until(|| fixture.socket.exists(), "controller socket");
        fixture
    }
    fn send(&self, command: &Command) -> Reply {
        ControllerClient::connect(&self.socket).unwrap().send(command).unwrap()
    }
    fn start(&self) {
        let reply = self.send(&Command::StartConfiguredCapture);
        assert!(matches!(reply, Reply::Started { .. }), "{reply:?}");
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.controller.kill();
        let _ = self.controller.wait();
        if std::thread::panicking() {
            eprintln!("Lifecycle fixture retained for diagnosis: {}", self.root.display());
        } else {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
}

fn executable(path: &Path, contents: &str) {
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o700).open(path).unwrap();
    file.write_all(contents.as_bytes()).unwrap();
}
fn wait_until(mut check: impl FnMut() -> bool, label: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !check() {
        assert!(Instant::now() < deadline, "Timed out waiting for {label}");
        std::thread::sleep(Duration::from_millis(20));
    }
}
fn alive(pid: u32) -> bool {
    PathBuf::from(format!("/proc/{pid}")).exists()
}
fn helper_pid(root: &Path, name: &str) -> u32 {
    let path = root.join(name);
    wait_until(|| path.exists(), name);
    std::fs::read_to_string(path).unwrap().parse().unwrap()
}

/// The real private window protocol, with a fixture event loop rather than GPUI.
struct Window {
    stop: Arc<AtomicBool>,
    closed_by_quit: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    opened: Arc<Mutex<Vec<serde_json::Value>>>,
}
impl Window {
    fn new(runtime: &Path) -> Self {
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(runtime.join("ui.lock"))
            .unwrap();
        // SAFETY: fixture owns the descriptor until its event loop has stopped.
        assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }, 0);
        let socket = runtime.join("ui.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let closed_by_quit = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let quit = closed_by_quit.clone();
        let opened = Arc::new(Mutex::new(Vec::new()));
        let opens = opened.clone();
        let worker = std::thread::spawn(move || {
            let _lock: File = lock;
            while !cancel.load(Ordering::SeqCst) {
                if let Ok((mut stream, _)) = listener.accept() {
                    stream.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
                    let mut line = String::new();
                    BufReader::new(stream.try_clone().unwrap()).read_line(&mut line).unwrap();
                    let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                    stream.write_all(b"accepted\n").unwrap();
                    if request["action"] == "quit" {
                        quit.store(true, Ordering::SeqCst);
                        break;
                    } else if request["action"] == "open" {
                        opens.lock().unwrap().push(request);
                    }
                } else {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            std::fs::remove_file(socket).unwrap();
        });
        Self { stop, closed_by_quit, worker: Some(worker), opened }
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap();
        }
    }
}

#[test]
fn settings_persist_and_apply_to_the_next_capture_while_protecting_the_active_buffer() {
    let fixture = Fixture::new();
    assert!(matches!(fixture.send(&Command::GetRecordingDefaults),
        Reply::RecordingDefaults { defaults } if defaults.capture.replay_seconds == 300
    ));
    let change = |change| fixture.send(&Command::ChangeRecordingDefaults { change });
    assert!(matches!(change(RecordingChange::ReplaySeconds(60)),
        Reply::RecordingDefaults { defaults } if defaults.capture.replay_seconds == 60
    ));
    let folder = fixture.root.join("New Library");
    let root = folder.to_str().unwrap().to_owned();
    assert!(matches!(fixture.send(&Command::SetLibrary { root: root.clone() }),
        Reply::Library { root: selected, .. } if selected == root
    ));
    assert_eq!(
        laqtah_storage::config_file::load_from(&fixture.root.join("config")).unwrap().library.root,
        root
    );
    assert!(fixture.original.exists());

    fixture.start();
    assert!(matches!(fixture.send(&Command::Status),
        Reply::Status { state } if state.settings.as_ref().is_some_and(|settings| settings.replay_seconds == 60)
    ));
    assert!(matches!(change(RecordingChange::ReplaySeconds(120)),
        Reply::Error { message } if message.contains("Stop recording")
    ));
    assert!(matches!(fixture.send(&Command::GetRecordingDefaults),
        Reply::RecordingDefaults { defaults } if defaults.capture.replay_seconds == 60
    ));
    assert!(matches!(fixture.send(&Command::StopCapture), Reply::Stopped));
}

#[test]
fn window_close_keeps_capture_but_full_quit_stops_capture_export_and_window() {
    let mut fixture = Fixture::new();
    fixture.start();
    let recorder = helper_pid(&fixture.root, "recorder.pid");
    let window = Window::new(&fixture.root.join("runtime"));
    drop(window); // Window X does not send a recorder shutdown command.
    assert!(matches!(fixture.send(&Command::Status), Reply::Status { state }
        if matches!(state.status, CaptureStatus::Filling | CaptureStatus::Ready)));
    assert!(alive(recorder));
    let window = Window::new(&fixture.root.join("runtime"));
    let socket = fixture.socket.clone();
    let edits = EditModel {
        clip_id: fixture.clip_id.clone(),
        trim_start: 0.0,
        trim_end: 2.0,
        tracks: vec![],
        version: 1,
        segments: Vec::new(),
        sources: Vec::new(),
        settings: Default::default(),
        texts: Vec::new(),
        graphics: Vec::new(),
        captions: Vec::new(),
        markers: Vec::new(),
        audio_detached: false,
        audio_clips: Vec::new(),
    };
    let export = std::thread::spawn(move || {
        ControllerClient::connect(&socket).unwrap().send(&Command::ExportClip { edits }).unwrap()
    });
    let exporter = helper_pid(&fixture.root, "exporter.pid");
    assert!(matches!(fixture.send(&Command::Shutdown), Reply::Stopped));
    assert!(
        matches!(export.join().unwrap(), Reply::Error { message } if message.contains("cancelled"))
    );
    wait_until(|| fixture.controller.try_wait().unwrap().is_some(), "controller exit");
    assert!(window.closed_by_quit.load(Ordering::SeqCst));
    assert!(!alive(recorder));
    assert!(!alive(exporter));
    assert_eq!(std::fs::read(&fixture.original).unwrap(), b"immutable original fixture");
    assert!(!fixture.socket.exists());
    let exports = fixture.original.parent().unwrap().join("Exports");
    assert!(std::fs::read_dir(exports).unwrap().next().is_none());
}

#[test]
fn quit_waits_for_an_accepted_save_without_restart_or_history_loss() {
    let mut fixture = Fixture::new();
    fixture.start();
    let recorder = helper_pid(&fixture.root, "recorder.pid");
    let socket = fixture.socket.clone();
    let save = std::thread::spawn(move || {
        ControllerClient::connect(&socket)
            .unwrap()
            .send(&Command::SaveClip {
                request: SaveRequest { request_id: "pending-save".into(), seconds: None },
            })
            .unwrap()
    });
    wait_until(|| fixture.root.join("saving").exists(), "accepted save");
    let socket = fixture.socket.clone();
    let quit = std::thread::spawn(move || {
        ControllerClient::connect(&socket).unwrap().send(&Command::Shutdown).unwrap()
    });
    wait_until(
        || matches!(fixture.send(&Command::DesktopStatus), Reply::Desktop { status } if status.quitting),
        "quit state",
    );
    assert!(matches!(fixture.send(&Command::StartConfiguredCapture), Reply::Error { .. }));
    assert!(alive(recorder));
    std::fs::write(fixture.root.join("finish-save"), b"release").unwrap();
    let result = match save.join().unwrap() {
        Reply::Saved { result } => result,
        reply => panic!("{reply:?}"),
    };
    assert!(matches!(quit.join().unwrap(), Reply::Stopped));
    wait_until(|| fixture.controller.try_wait().unwrap().is_some(), "controller exit");
    assert_eq!(std::fs::read(result.path).unwrap(), b"saved replay fixture");
    assert!(!alive(recorder));
    assert_eq!(std::fs::read(&fixture.original).unwrap(), b"immutable original fixture");
}

#[test]
fn gallery_thumbnail_uses_the_saved_cover_after_reopening() {
    let fixture = Fixture::new();
    let cover = laqtah_media::library::next_cover_path(&fixture.original, &fixture.clip_id);
    image::RgbaImage::from_pixel(32, 18, image::Rgba([32, 160, 96, 255])).save(&cover).unwrap();
    let reply = fixture.send(&Command::Thumbnail { clip_id: fixture.clip_id.clone() });
    assert!(matches!(reply, Reply::Thumbnail { path, .. } if Path::new(&path) == cover));
}

#[test]
fn native_tray_and_notifications_use_one_recorder_and_quit_all_owned_workers() {
    let mut desktop = desktop::Desktop::new();
    let mut fixture = Fixture::with_desktop(Some(desktop.address()));
    let window = Window::new(&fixture.root.join("runtime"));
    wait_until(
        || {
            matches!(fixture.send(&Command::DesktopStatus), Reply::Desktop { status }
        if status.tray && status.notifications)
        },
        "private desktop adapters",
    );
    wait_until(|| desktop.has_item("Start recording"), "tray menu");
    desktop.click("Start recording");
    wait_until(
        || {
            matches!(fixture.send(&Command::Status), Reply::Status { state }
        if matches!(state.status, CaptureStatus::Filling | CaptureStatus::Ready))
        },
        "tray recording start",
    );
    let recorder = helper_pid(&fixture.root, "recorder.pid");
    // A forged click beneath a disabled options submenu must still be rejected by core.
    // Its foreground error also establishes the notification watcher's window baseline.
    wait_until(|| desktop.has_item("1920x1080@60"), "recording options");
    desktop.click("1920x1080@60");
    let error = desktop.next_notification();
    assert!(error.body.contains("Stop recording before changing recording options"));
    assert!(error.silent);
    drop(window);
    let background = desktop.next_notification();
    assert_eq!(background.title, "Laqtah is recording in the background.");
    assert_eq!(
        background.body,
        "You can use the tray icon to save a replay, stop recording, or quit Laqtah."
    );
    assert!(background.silent);
    assert_eq!(background.actions, ["default", "Open Laqtah"]);
    let window = Window::new(&fixture.root.join("runtime"));
    desktop.activate_notification(background.id);
    wait_until(|| !window.opened.lock().unwrap().is_empty(), "notification activation");
    assert_eq!(window.opened.lock().unwrap()[0]["destination"]["target"], "window");
    // The native preference callback writes the same defaults the window reads.
    desktop.click("Record detected games automatically");
    wait_until(
        || {
            laqtah_storage::config_file::load_from(&fixture.root.join("config"))
                .unwrap()
                .capture
                .auto_record
        },
        "tray preference persistence",
    );
    wait_until(
        || desktop.is_checked("Record detected games automatically"),
        "checked tray preference",
    );
    assert_eq!(helper_pid(&fixture.root, "recorder.pid"), recorder, "The toggle replaced capture");
    // Turning it off again ensures the fixture never auto-records a game outside this test.
    desktop.click("Record detected games automatically");
    wait_until(
        || {
            !laqtah_storage::config_file::load_from(&fixture.root.join("config"))
                .unwrap()
                .capture
                .auto_record
        },
        "tray preference disable",
    );
    let socket = fixture.socket.clone();
    let edits = EditModel {
        clip_id: fixture.clip_id.clone(),
        trim_start: 0.0,
        trim_end: 2.0,
        tracks: vec![],
        version: 1,
        segments: Vec::new(),
        sources: Vec::new(),
        settings: Default::default(),
        texts: Vec::new(),
        graphics: Vec::new(),
        captions: Vec::new(),
        markers: Vec::new(),
        audio_detached: false,
        audio_clips: Vec::new(),
    };
    let export = std::thread::spawn(move || {
        ControllerClient::connect(&socket).unwrap().send(&Command::ExportClip { edits }).unwrap()
    });
    let exporter = helper_pid(&fixture.root, "exporter.pid");
    desktop.click("Quit Laqtah");
    wait_until(|| fixture.controller.try_wait().unwrap().is_some(), "tray-driven whole-app exit");
    assert!(
        matches!(export.join().unwrap(), Reply::Error { message } if message.contains("cancelled"))
    );
    assert!(window.closed_by_quit.load(Ordering::SeqCst));
    assert!(!alive(recorder));
    assert!(!alive(exporter));
    assert!(!fixture.socket.exists());
    assert_eq!(std::fs::read(&fixture.original).unwrap(), b"immutable original fixture");
}

const RECORDER: &str = r#"#!/usr/bin/python3
import json, os, pathlib, socket, sys, time
args = sys.argv[1:]
if '--version' in args:
    print('6.1.5'); sys.exit(0)
if '--info' in args:
    print('section=video_codecs\nh264\nh264_software\n'); sys.exit(0)
if '--list-capture-options' in args:
    print('fixture-monitor|1280x720'); sys.exit(0)
if '--list-audio-devices' in args or '--list-application-audio' in args:
    sys.exit(0)
root = pathlib.Path(os.environ['LAQTAH_FIXTURE'])
(root / 'recorder.pid').write_text(str(os.getpid()))
path = args[args.index('-ipc') + 1]
inbox = pathlib.Path(args[args.index('-o') + 1])
with socket.socket(socket.AF_UNIX) as server:
    server.bind(path); server.listen(8)
    while True:
        connection, _ = server.accept()
        with connection:
            data = connection.makefile('rb').readline()
            if not data: continue
            request = json.loads(data)
            reply = {'id':request['id'], 'result':'ok'}
            if request['name'] == 'save-replay':
                (root / 'saving').touch()
                while not (root / 'finish-save').exists(): time.sleep(0.01)
                saved = inbox / 'fixture-save.mp4'
                saved.write_bytes(b'saved replay fixture')
                reply['data'] = str(saved)
            connection.sendall((json.dumps(reply) + '\n').encode())
            if request['name'] == 'stop': break
os.unlink(path)
"#;

const EXPORTER: &str = r#"#!/usr/bin/python3
import os, pathlib, sys, time
root = pathlib.Path(os.environ['LAQTAH_FIXTURE'])
pathlib.Path(sys.argv[-1]).write_bytes(b'unfinished export')
(root / 'exporter.pid').write_text(str(os.getpid()))
while True: time.sleep(1)
"#;

const PROBE: &str = r#"#!/usr/bin/python3
import json
print(json.dumps({'format':{'format_name':'mp4', 'duration':'8.0', 'size':'64'},
'streams':[{'index':0, 'codec_type':'video', 'codec_name':'h264', 'width':1280,
'height':720, 'avg_frame_rate':'30/1', 'start_time':'0.0'}]}))
"#;
