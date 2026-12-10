//! Native freedesktop notifications owned by the recorder, including windowless feedback.
use super::*;
use anyhow::{Context, Result, bail};
use laqtah_ipc::ui_instance::{self, Target};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const BACKGROUND_BODY: &str =
    "You can use the tray icon to save a replay, stop recording, or quit Laqtah.";

/// The freedesktop action id every notice offers: open the clip or the window.
const DEFAULT_ACTION: &str = "default";
/// The saved notice's second action id: open the clip's containing folder.
const FOLDER_ACTION: &str = "folder";

pub(crate) enum Notice {
    Saved {
        title: String,
        seconds: f64,
        clip_id: String,
        /// The folder that contains the saved file, when the path has a parent.
        folder: Option<PathBuf>,
    },
    Exported,
    Error {
        message: String,
        always: bool,
    },
    Background {
        recording: bool,
        tray: bool,
    },
    /// A newer release exists. Notify-only: the body carries the release URL; Laqtah never
    /// downloads or installs it.
    UpdateAvailable {
        version: String,
        url: String,
        notes: String,
    },
}

impl Notice {
    fn text(&self) -> (String, String) {
        match self {
            Self::Saved { title, seconds, .. } => (
                format!("Replay saved: {title}"),
                format!("{title} · {seconds:.1} seconds. Open Laqtah to view your replay."),
            ),
            Self::Exported => ("Export ready".into(), "Open Laqtah to view your clips.".into()),
            Self::Error { message, .. } => ("Laqtah needs attention".into(), message.chars().take(500).collect()),
            Self::Background { recording, tray } => (
                if *recording { "Laqtah is recording in the background." } else { "Laqtah is running in the background." }.into(),
                if *tray { BACKGROUND_BODY } else { "Open Laqtah to save a replay, stop recording, or quit Laqtah. The tray icon is unavailable on this desktop." }.into(),
            ),
            Self::UpdateAvailable { version, url, notes } => {
                let notes = notes.trim();
                let body = if notes.is_empty() {
                    format!("Version {version} is available: {url}")
                } else {
                    format!(
                        "Version {version} is available: {url} - {}",
                        notes.chars().take(200).collect::<String>()
                    )
                };
                (format!("Laqtah {version} is available"), body)
            }
        }
    }

    fn destination(&self) -> Target {
        match self {
            Self::Saved { clip_id, .. } => Target::Clip(clip_id.clone()),
            _ => Target::Window,
        }
    }

    /// The containing folder of the saved file, when this notice is a save.
    fn folder(&self) -> Option<PathBuf> {
        match self {
            Self::Saved { folder, .. } => folder.clone(),
            _ => None,
        }
    }
}

/// The action id/label pairs one notice offers, flattened for the `Notify` buttons argument.
///
/// Only the saved notice adds "Open folder"; other notices keep their single open action. A
/// desktop without the `actions` capability gets no buttons at all.
fn action_buttons(notice: &Notice, has_actions: bool) -> Vec<&'static str> {
    if !has_actions {
        return Vec::new();
    }
    match notice {
        Notice::Saved { .. } => {
            vec![DEFAULT_ACTION, "Open Laqtah", FOLDER_ACTION, "Open folder"]
        }
        _ => vec![DEFAULT_ACTION, "Open Laqtah"],
    }
}

/// What one notification id was told to do when its action fired.
struct Route {
    destination: Target,
    folder: Option<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
enum RoutedAction {
    Open(Target),
    OpenFolder(PathBuf),
}

/// Resolves an `ActionInvoked` signal against the notification id that carried the buttons.
///
/// The action strings are per notification on the freedesktop bus, so a stale `folder` signal
/// can only reach the folder stored under its own id.
fn route_action(routes: &HashMap<u32, Route>, id: u32, action: &str) -> Option<RoutedAction> {
    let route = routes.get(&id)?;
    match action {
        DEFAULT_ACTION => Some(RoutedAction::Open(route.destination.clone())),
        FOLDER_ACTION => route.folder.clone().map(RoutedAction::OpenFolder),
        _ => None,
    }
}

fn open_folder(folder: &Path) -> Result<()> {
    let status = std::process::Command::new("xdg-open")
        .arg(folder)
        .status()
        .with_context(|| format!("Could not open {}", folder.display()))?;
    if !status.success() {
        bail!("The folder opener exited with {status}");
    }
    Ok(())
}

pub(crate) struct Feedback {
    tx: tokio::sync::mpsc::Sender<Notice>,
    rx: Mutex<Option<tokio::sync::mpsc::Receiver<Notice>>>,
    stop: Arc<AtomicBool>,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Feedback {
    pub(crate) fn new() -> Self {
        let (tx, rx) = tokio::sync::mpsc::channel(16);
        Self {
            tx,
            rx: Mutex::new(Some(rx)),
            stop: Arc::new(AtomicBool::new(false)),
            worker: Mutex::new(None),
        }
    }

    pub(crate) fn push(&self, notice: Notice) {
        // Feedback must never block capture/save completion or accumulate unbounded work.
        if !self.stop.load(Ordering::SeqCst) {
            let _ = self.tx.try_send(notice);
        }
    }

    pub(crate) fn start(
        &self,
        controller: Weak<Controller>,
        status: Arc<Mutex<DesktopStatus>>,
    ) -> Result<()> {
        let Some(mut rx) =
            self.rx.lock().map_err(|_| anyhow::anyhow!("Notifications unavailable"))?.take()
        else {
            return Ok(());
        };
        let stop = self.stop.clone();
        let worker =
            std::thread::Builder::new().name("desktop-notifications".into()).spawn(move || {
                tokio::runtime::Runtime::new().unwrap().block_on(async move {
                    while !stop.load(Ordering::SeqCst) {
                        let result = serve(&controller, &status, &stop, &mut rx).await;
                        if let Err(error) = result {
                            if let Ok(mut status) = status.lock() {
                                status.notifications = false;
                                status.notification_error =
                                    Some(format!("Desktop notifications unavailable: {error:#}"));
                            }
                        }
                        for _ in 0..60 {
                            if stop.load(Ordering::SeqCst) {
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(250)).await;
                        }
                    }
                });
            })?;
        *self.worker.lock().map_err(|_| anyhow::anyhow!("Notifications unavailable"))? =
            Some(worker);
        Ok(())
    }

    pub(crate) fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(mut worker) = self.worker.lock() {
            if let Some(worker) = worker.take() {
                let _ = worker.join();
            }
        }
    }
}

/// One replacement slot per notification family; repeated identical errors/close events cool down.
#[derive(Default)]
struct Policy {
    recent: HashMap<String, Instant>,
}
impl Policy {
    fn accept(&mut self, notice: &Notice, now: Instant) -> bool {
        self.recent.retain(|_, at| now.duration_since(*at) < Duration::from_secs(30));
        let key = match notice {
            Notice::Saved { clip_id, .. } => format!("save:{clip_id}"),
            Notice::Exported => "export".into(),
            Notice::Error { message, .. } => format!("error:{message}"),
            Notice::Background { .. } => "background".into(),
            Notice::UpdateAvailable { version, .. } => format!("update:{version}"),
        };
        if self.recent.contains_key(&key) {
            return false;
        }
        if self.recent.len() >= 64 {
            if let Some(oldest) =
                self.recent.iter().min_by_key(|(_, at)| **at).map(|(key, _)| key.clone())
            {
                self.recent.remove(&oldest);
            }
        }
        self.recent.insert(key, now);
        true
    }
}

async fn serve(
    controller: &Weak<Controller>,
    status: &Arc<Mutex<DesktopStatus>>,
    stop: &AtomicBool,
    notices: &mut tokio::sync::mpsc::Receiver<Notice>,
) -> Result<()> {
    use zbus::{Proxy, Variant as Value};
    let connection =
        zbus::connection::Builder::session().method_timeout(Duration::from_secs(2)).build().await?;
    let proxy = Proxy::new(
        &connection,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
    )
    .await?;
    let capabilities: Vec<String> = proxy.call("GetCapabilities", &()).await?;
    let has_actions = capabilities.iter().any(|capability| capability == "actions");
    let mut actions = proxy.receive_signal("ActionInvoked").await?;
    let mut tokens = proxy.receive_signal("ActivationToken").await?;
    if let Ok(mut status) = status.lock() {
        status.notifications = true;
        status.notification_error = (!has_actions).then(|| "This desktop does not offer notification actions. Use the tray icon or launcher to open Laqtah.".into());
    }
    let mut was_open = ui_instance::is_open();
    let mut last_error = None;
    let mut policy = Policy::default();
    let mut replacements = [0u32; 3];
    let mut routes: HashMap<u32, Route> = HashMap::new();
    let mut activation_tokens = HashMap::new();
    while !stop.load(Ordering::SeqCst) {
        enum Event {
            Notice(Option<Notice>),
            Action(Option<zbus::Message>),
            Token(Option<zbus::Message>),
            Tick,
        }
        let event = tokio::select! {
            notice = notices.recv() => Event::Notice(notice),
            action = actions.next() => Event::Action(action),
            token = tokens.next() => Event::Token(token),
            _ = tokio::time::sleep(Duration::from_millis(250)) => Event::Tick,
        };
        let Some(controller) = controller.upgrade() else {
            break;
        };
        if controller.is_quitting() {
            was_open = ui_instance::is_open();
            continue;
        }
        let open = ui_instance::is_open();
        let mut outgoing = Vec::new();
        match event {
            Event::Notice(Some(notice)) => outgoing.push(notice),
            Event::Action(Some(message)) => {
                let (id, action): (u32, String) = message.body().deserialize()?;
                match route_action(&routes, id, &action) {
                    Some(RoutedAction::Open(destination)) => {
                        let controller = controller.clone();
                        let token: Option<String> = activation_tokens.remove(&id);
                        let result = tokio::task::spawn_blocking({
                            let controller = controller.clone();
                            move || controller.open_ui(destination, token.as_deref())
                        })
                        .await
                        .unwrap_or_else(|error| Err(anyhow::anyhow!(error)));
                        if let Err(error) = result {
                            controller.desktop_error(&format!("Could not open Laqtah: {error:#}"));
                        }
                    }
                    Some(RoutedAction::OpenFolder(folder)) => {
                        let controller = controller.clone();
                        let result = tokio::task::spawn_blocking(move || open_folder(&folder))
                            .await
                            .unwrap_or_else(|error| Err(anyhow::anyhow!(error)));
                        if let Err(error) = result {
                            controller.desktop_error(&format!(
                                "Could not open the clip folder: {error:#}"
                            ));
                        }
                    }
                    None => {}
                }
            }
            Event::Action(None) | Event::Notice(None) => break,
            Event::Token(Some(message)) => {
                if let Ok((id, token)) = message.body().deserialize::<(u32, String)>() {
                    if routes.contains_key(&id) && token.len() <= 4096 {
                        activation_tokens.insert(id, token);
                    }
                }
            }
            Event::Token(None) => break,
            Event::Tick => {}
        }
        if let Reply::Status { state } = controller.handle(Command::Status) {
            if was_open && !open {
                let tray = status.lock().is_ok_and(|status| status.tray);
                outgoing.push(Notice::Background {
                    recording: !matches!(
                        state.status,
                        CaptureStatus::Stopped | CaptureStatus::Failed
                    ),
                    tray,
                });
            }
            if state.status == CaptureStatus::Failed && state.error != last_error {
                if let Some(message) = &state.error {
                    outgoing.push(Notice::Error { message: message.clone(), always: false });
                }
            }
            last_error = state.error;
        }
        was_open = open;
        drop(controller);
        for notice in outgoing {
            let always = matches!(&notice, Notice::Error { always: true, .. });
            if (open && !always) || !policy.accept(&notice, Instant::now()) {
                continue;
            }
            let slot = match &notice {
                Notice::Background { .. } => 0,
                Notice::Error { .. } => 2,
                _ => 1,
            };
            let (title, body) = notice.text();
            let body = body.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
            let hints: HashMap<&str, Value<'_>> = HashMap::from([
                ("desktop-entry", Value::from("laqtah")),
                ("suppress-sound", Value::from(true)),
                ("transient", Value::from(true)),
                ("urgency", Value::from(1u8)),
            ]);
            let buttons = action_buttons(&notice, has_actions);
            let previous = replacements[slot];
            let id: u32 = proxy
                .call(
                    "Notify",
                    &("Laqtah", previous, "camera-video", &title, &body, buttons, hints, 6000i32),
                )
                .await?;
            if previous != 0 {
                routes.remove(&previous);
                activation_tokens.remove(&previous);
            }
            routes.insert(id, Route { destination: notice.destination(), folder: notice.folder() });
            replacements[slot] = id;
        }
    }
    for id in replacements.into_iter().filter(|id| *id != 0) {
        let _: zbus::Result<()> = proxy.call("CloseNotification", &(id,)).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_copy_matches_the_approved_body_for_both_states() {
        for recording in [false, true] {
            let (title, body) = Notice::Background { recording, tray: true }.text();
            assert_eq!(body, BACKGROUND_BODY);
            assert_eq!(title.contains("recording"), recording);
        }
    }

    #[test]
    fn repeated_close_notifications_are_suppressed_but_new_saves_are_not() {
        let mut policy = Policy::default();
        let now = Instant::now();
        let notice = Notice::Background { recording: true, tray: true };
        assert!(policy.accept(&notice, now));
        assert!(!policy.accept(&notice, now + Duration::from_secs(1)));
        assert!(policy.accept(
            &Notice::Saved {
                title: "Clip".into(),
                seconds: 30.0,
                clip_id: "new".into(),
                folder: None,
            },
            now
        ));
        assert!(policy.accept(&notice, now + Duration::from_secs(31)));
    }

    #[test]
    fn an_update_notice_names_the_version_and_release_link() {
        let notice = Notice::UpdateAvailable {
            version: "1.4.0".into(),
            url: "https://example.com/laqtah-1.4.0".into(),
            notes: "Improved capture".into(),
        };
        let (title, body) = notice.text();
        assert!(title.contains("1.4.0"));
        assert!(body.contains("https://example.com/laqtah-1.4.0"));
        assert!(body.contains("Improved capture"));

        let notice = Notice::UpdateAvailable {
            version: "1.4.0".into(),
            url: "https://example.com/laqtah-1.4.0".into(),
            notes: "  ".into(),
        };
        let (_, body) = notice.text();
        assert!(body.contains("Version 1.4.0"));
        assert!(body.contains("https://example.com/laqtah-1.4.0"));
    }

    #[test]
    fn a_saved_notification_names_the_clip_and_its_duration() {
        let (title, body) = Notice::Saved {
            title: "Laqtah 2026-12-09 12-34".into(),
            seconds: 48.2,
            clip_id: "clip-1".into(),
            folder: Some("/home/user/Videos/Laqtah/Game".into()),
        }
        .text();
        assert!(title.contains("Laqtah 2026-12-09 12-34"));
        assert!(body.contains("48.2 seconds"));
    }

    #[test]
    fn only_the_saved_notice_adds_the_open_folder_action() {
        let saved = Notice::Saved {
            title: "Clip".into(),
            seconds: 30.0,
            clip_id: "clip-1".into(),
            folder: Some("/home/user/Videos/Laqtah/Game".into()),
        };
        assert_eq!(
            action_buttons(&saved, true),
            ["default", "Open Laqtah", "folder", "Open folder"]
        );
        let background = Notice::Background { recording: false, tray: true };
        assert_eq!(action_buttons(&background, true), ["default", "Open Laqtah"]);
        assert!(action_buttons(&background, false).is_empty());
        assert!(action_buttons(&saved, false).is_empty());
    }

    #[test]
    fn actions_are_routed_through_the_notification_that_offered_them() {
        let mut routes = HashMap::new();
        routes.insert(
            7,
            Route {
                destination: Target::Clip("clip-7".into()),
                folder: Some("/home/user/Videos/Laqtah/Game".into()),
            },
        );
        routes.insert(8, Route { destination: Target::Window, folder: None });
        assert_eq!(
            route_action(&routes, 7, "folder"),
            Some(RoutedAction::OpenFolder("/home/user/Videos/Laqtah/Game".into()))
        );
        assert_eq!(
            route_action(&routes, 7, "default"),
            Some(RoutedAction::Open(Target::Clip("clip-7".into())))
        );
        assert_eq!(route_action(&routes, 8, "folder"), None, "no folder on this notice");
        assert_eq!(route_action(&routes, 9, "folder"), None, "unknown notification id");
        assert_eq!(route_action(&routes, 7, "dismiss"), None);
    }

    #[test]
    fn a_saved_notice_carries_the_folder_that_contains_its_file() {
        let path = Path::new("/home/user/Videos/Laqtah/Game/Laqtah clip.mp4");
        let folder = path.parent().map(Path::to_path_buf);
        let notice = Notice::Saved {
            title: "Laqtah clip".into(),
            seconds: 12.0,
            clip_id: "clip-1".into(),
            folder: folder.clone(),
        };
        assert_eq!(notice.folder(), folder);
        let background = Notice::Background { recording: false, tray: true };
        assert_eq!(background.folder(), None);
    }

    #[test]
    fn a_missing_tray_is_reported_instead_of_advertised_as_available() {
        let (_, body) = Notice::Background { recording: false, tray: false }.text();
        assert!(body.contains("tray icon is unavailable"));
        assert!(body.contains("Open Laqtah"));
    }
}
