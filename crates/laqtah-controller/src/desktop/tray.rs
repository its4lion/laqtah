//! Native menu projection of the same commands and persisted defaults as the window.
use super::*;
use ksni::{
    MenuItem,
    menu::{CheckmarkItem, StandardItem, SubMenu},
};
use laqtah_ipc::ui_instance::Target;
use laqtah_storage::settings::StoredSettings;

pub fn tray(
    controller: Weak<Controller>,
    status: Arc<Mutex<DesktopStatus>>,
    stop: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        tokio::runtime::Runtime::new().unwrap().block_on(async move {
            use ksni::TrayMethods;
            let tray = Tray {
                controller: controller.clone(),
                state: None,
                settings: StoredSettings::default(),
                capabilities: None,
                busy: false,
                quitting: false,
            };
            match tray.spawn().await {
                Ok(handle) => {
                    if let Ok(mut status) = status.lock() {
                        status.tray = true;
                    }
                    let mut polls = 0u32;
                    while let Some(controller) = controller.upgrade() {
                        if stop.load(Ordering::SeqCst) {
                            break;
                        }
                        let quitting = controller.is_quitting();
                        let state = match controller.handle(Command::Status) {
                            Reply::Status { state } => Some(state),
                            _ => None,
                        };
                        let settings = StoredSettings::load()
                            .or_else(|| {
                                state
                                    .as_ref()
                                    .and_then(|state| state.settings.as_ref())
                                    .map(StoredSettings::from_capture)
                            })
                            .unwrap_or_default();
                        let busy = controller.recorder_busy();
                        // Discovery stays off the native menu callback and does not run every second.
                        let capabilities = if polls.is_multiple_of(15) {
                            tokio::task::spawn_blocking(|| {
                                laqtah_capabilities::capture_targets().map(|capture_targets| {
                                    Capabilities {
                                        capture_targets,
                                        qualities: laqtah_capabilities::QUALITIES.to_vec(),
                                        replay_seconds_options: laqtah_capabilities::REPLAY_OPTIONS
                                            .to_vec(),
                                        ..Default::default()
                                    }
                                })
                            })
                            .await
                            .ok()
                            .and_then(|result| result.ok())
                        } else {
                            None
                        };
                        polls = polls.wrapping_add(1);
                        drop(controller);
                        handle
                            .update(move |tray| {
                                tray.state = state;
                                tray.settings = settings;
                                tray.busy = busy;
                                tray.quitting = quitting;
                                if capabilities.is_some() {
                                    tray.capabilities = capabilities;
                                }
                            })
                            .await;
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    }
                    handle.shutdown().await;
                }
                Err(error) => eprintln!("Tray unavailable (window controls still work): {error}"),
            }
            if let Ok(mut status) = status.lock() {
                status.tray = false;
            }
        })
    })
}

struct Tray {
    controller: Weak<Controller>,
    state: Option<CaptureState>,
    settings: StoredSettings,
    capabilities: Option<Capabilities>,
    busy: bool,
    quitting: bool,
}

impl Tray {
    fn running(&self) -> bool {
        self.state.as_ref().is_some_and(|state| {
            !matches!(state.status, CaptureStatus::Stopped | CaptureStatus::Failed)
        })
    }

    fn action(&self, command: Command) {
        if let Some(controller) = self.controller.upgrade() {
            std::thread::spawn(move || {
                if let Reply::Error { message } = controller.handle(command) {
                    controller.desktop_error(&message);
                }
            });
        }
    }

    fn open(&self, destination: Target) {
        let token = ksni::current_xdg_activation_token();
        if let Some(controller) = self.controller.upgrade() {
            std::thread::spawn(move || {
                if let Err(error) = controller.open_ui(destination, token.as_deref()) {
                    controller.desktop_error(&format!("Could not open Laqtah: {error:#}"));
                }
            });
        }
    }

    fn change(&self, change: impl FnOnce(&mut StoredSettings) + Send + 'static) {
        if let Some(controller) = self.controller.upgrade() {
            std::thread::spawn(move || {
                if let Err(error) = controller.change_defaults(change) {
                    controller
                        .desktop_error(&format!("Recording defaults were not changed: {error:#}"));
                }
            });
        }
    }

    fn save(&self, seconds: Option<u64>) {
        self.action(Command::SaveClip {
            request: SaveRequest {
                request_id: format!("tray-{}", laqtah_media::library::new_clip_id()),
                seconds,
            },
        });
    }

    /// Saves with the shared default length, the same one the window's Save button uses.
    fn save_preferred(&self) {
        self.save(self.settings.save_seconds.map(u64::from));
    }

    /// Applies one explicit length and remembers it for the next Save button / shortcut / tray
    /// save. The save happens immediately with the chosen length.
    fn save_and_remember(&self, seconds: Option<u32>) {
        self.change(move |stored| stored.save_seconds = seconds);
        self.save(seconds.map(u64::from));
    }

    fn status_label(&self) -> String {
        if self.quitting {
            return "Quitting Laqtah…".into();
        }
        let Some(state) = &self.state else {
            return "Connecting to recorder…".into();
        };
        let session = state.mode.is_session()
            || state.settings.as_ref().is_some_and(CaptureSettings::is_session);
        let status = match state.status {
            CaptureStatus::Stopped => "Not recording".to_string(),
            CaptureStatus::Starting => "Starting recording…".into(),
            CaptureStatus::Filling => "Recording · filling replay".into(),
            CaptureStatus::Ready => "Recording · replay ready".into(),
            CaptureStatus::Recording => {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|duration| duration.as_secs())
                    .unwrap_or(0);
                let elapsed =
                    state.started_at_unix.map_or(0, |started| now.saturating_sub(started));
                format!("Recording session · {}", tray_duration(elapsed))
            }
            CaptureStatus::Saving => {
                if session {
                    "Saving session…".into()
                } else {
                    "Saving replay…".into()
                }
            }
            CaptureStatus::Failed => "Recording stopped · error".into(),
        };
        let game = if self.running() {
            state.settings.as_ref().and_then(|settings| settings.game_name.as_deref())
        } else {
            state.detected_game.as_deref()
        };
        match game.filter(|game| !game.trim().is_empty()) {
            Some(game) => format!("{status} · {game}"),
            None => status,
        }
    }
}

fn tray_duration(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "laqtah".into()
    }
    fn title(&self) -> String {
        self.status_label()
    }
    fn icon_name(&self) -> String {
        if self.running() { "media-record" } else { "camera-video" }.into()
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "Laqtah".into(),
            description: self.status_label(),
            ..Default::default()
        }
    }
    fn activate(&mut self, _: i32, _: i32) {
        self.open(Target::Window);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let running = self.running();
        let quitting = self.controller.upgrade().is_none_or(|c| c.is_quitting());
        let controls = !quitting && !self.busy && self.state.is_some();
        let session = self.settings.mode.is_session()
            || self.state.as_ref().is_some_and(|state| {
                state.mode.is_session()
                    || state.settings.as_ref().is_some_and(CaptureSettings::is_session)
            });
        let save_enabled = !session
            && controls
            && self.state.as_ref().is_some_and(|state| {
                matches!(state.status, CaptureStatus::Filling | CaptureStatus::Ready)
            });
        let options_enabled = controls && !running;
        let mut menu = vec![
            StandardItem {
                label: literal(&self.status_label()),
                enabled: false,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Open Laqtah".into(),
                enabled: !quitting,
                activate: Box::new(|this: &mut Self| this.open(Target::Window)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: if running {
                    if session { "Stop session" } else { "Stop recording" }
                } else if session {
                    "Start session"
                } else {
                    "Start recording"
                }
                .into(),
                enabled: controls && (running || !self.settings.target_id.is_empty()),
                activate: Box::new(|this: &mut Self| {
                    this.action(if this.running() {
                        Command::StopCapture
                    } else {
                        Command::StartConfiguredCapture
                    })
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: if session {
                    "Save replay · unavailable in full session"
                } else {
                    "Save replay"
                }
                .into(),
                enabled: save_enabled,
                activate: Box::new(|this: &mut Self| this.save_preferred()),
                ..Default::default()
            }
            .into(),
        ];
        if !session {
            menu.push(
                SubMenu {
                    label: "Save replay length".into(),
                    enabled: save_enabled,
                    submenu: [
                        ("Save full buffer", None),
                        ("Save last 30 s", Some(30)),
                        ("Save last 60 s", Some(60)),
                        ("Save last 120 s", Some(120)),
                    ]
                    .into_iter()
                    .map(|(label, seconds)| {
                        CheckmarkItem {
                            label: label.into(),
                            checked: self.settings.save_seconds == seconds,
                            activate: Box::new(move |this: &mut Self| {
                                this.save_and_remember(seconds)
                            }),
                            ..Default::default()
                        }
                        .into()
                    })
                    .collect(),
                    ..Default::default()
                }
                .into(),
            );
        }
        menu.push(MenuItem::Separator);
        if let Some(capabilities) = &self.capabilities {
            let targets = capabilities
                .capture_targets
                .iter()
                .map(|target| {
                    let id = target.id.clone();
                    CheckmarkItem {
                        label: literal(&target.label),
                        checked: self.settings.target_id == id,
                        activate: Box::new(move |this: &mut Self| {
                            let id = id.clone();
                            this.change(move |stored| stored.target_id = id);
                        }),
                        ..Default::default()
                    }
                    .into()
                })
                .collect();
            menu.push(
                SubMenu {
                    label: "Capture target".into(),
                    enabled: options_enabled,
                    submenu: targets,
                    ..Default::default()
                }
                .into(),
            );
            let qualities = capabilities
                .qualities
                .iter()
                .map(|quality| {
                    let quality = *quality;
                    CheckmarkItem {
                        label: quality.label(),
                        checked: self.settings.quality == Some(quality),
                        activate: Box::new(move |this: &mut Self| {
                            this.change(move |stored| stored.quality = Some(quality))
                        }),
                        ..Default::default()
                    }
                    .into()
                })
                .collect();
            menu.push(
                SubMenu {
                    label: "Recording quality".into(),
                    enabled: options_enabled,
                    submenu: qualities,
                    ..Default::default()
                }
                .into(),
            );
            let lengths = capabilities
                .replay_seconds_options
                .iter()
                .map(|seconds| {
                    let seconds = *seconds;
                    CheckmarkItem {
                        label: format!("{seconds} s"),
                        checked: self.settings.replay_seconds == seconds,
                        activate: Box::new(move |this: &mut Self| {
                            this.change(move |stored| stored.replay_seconds = seconds)
                        }),
                        ..Default::default()
                    }
                    .into()
                })
                .collect();
            menu.push(
                SubMenu {
                    label: "Replay buffer".into(),
                    enabled: options_enabled,
                    submenu: lengths,
                    ..Default::default()
                }
                .into(),
            );
        }
        let auto = !self.settings.auto_record;
        menu.extend([
            CheckmarkItem {
                label: "Record detected games automatically".into(),
                enabled: !quitting,
                checked: self.settings.auto_record,
                activate: Box::new(move |this: &mut Self| {
                    this.change(move |stored| stored.auto_record = auto)
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Library…".into(),
                enabled: !quitting,
                activate: Box::new(|this: &mut Self| this.open(Target::Clips)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Settings…".into(),
                enabled: !quitting,
                activate: Box::new(|this: &mut Self| this.open(Target::Settings)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit Laqtah".into(),
                enabled: !quitting,
                activate: Box::new(|this: &mut Self| this.action(Command::Shutdown)),
                ..Default::default()
            }
            .into(),
        ]);
        menu
    }
}

fn literal(label: &str) -> String {
    label.replace('_', "__")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ksni::Tray as _;

    #[test]
    fn idle_tray_keeps_start_and_full_quit_and_disables_save() {
        let tray = Tray {
            controller: Weak::new(),
            state: None,
            settings: StoredSettings::default(),
            capabilities: None,
            busy: false,
            quitting: false,
        };
        let menu = tray.menu();
        assert!(menu.iter().any(
            |item| matches!(item, MenuItem::Standard(item) if item.label == "Start recording")
        ));
        assert!(
            menu.iter().any(
                |item| matches!(item, MenuItem::Standard(item) if item.label == "Quit Laqtah")
            )
        );
        assert!(menu.iter().any(|item| matches!(item, MenuItem::Standard(item) if item.label == "Save replay" && !item.enabled)));
    }

    fn session_tray(status: CaptureStatus) -> Tray {
        let mut settings = StoredSettings::default();
        settings.target_id = "DP-2".into();
        settings.mode = laqtah_contract::CaptureMode::Session;
        Tray {
            controller: Weak::new(),
            state: Some(CaptureState {
                status,
                mode: laqtah_contract::CaptureMode::Session,
                settings: Some(settings.capture()),
                buffer_seconds: 300,
                available_seconds_estimate: 0,
                started_at_unix: Some(1),
                last_saved: None,
                error: None,
                detected_game: None,
            }),
            settings,
            capabilities: None,
            busy: false,
            quitting: false,
        }
    }

    #[test]
    fn full_session_tray_starts_a_session_and_never_offers_a_replay_save() {
        let tray = session_tray(CaptureStatus::Stopped);
        let menu = tray.menu();
        assert!(
            menu.iter().any(
                |item| matches!(item, MenuItem::Standard(item) if item.label == "Start session")
            )
        );
        assert!(menu.iter().any(|item| matches!(
            item,
            MenuItem::Standard(item)
                if item.label.contains("Save replay") && item.label.contains("unavailable") && !item.enabled
        )));
        assert!(!menu.iter().any(
            |item| matches!(item, MenuItem::SubMenu(item) if item.label == "Save replay length")
        ));

        let tray = session_tray(CaptureStatus::Recording);
        let menu = tray.menu();
        assert!(tray.status_label().starts_with("Recording session · "), "{}", tray.status_label());
        assert!(menu.iter().any(|item| matches!(
            item,
            MenuItem::Standard(item) if item.label == "Stop session"
        )));
        assert!(!menu.iter().any(|item| matches!(
            item,
            MenuItem::Standard(item) if item.label == "Save replay" && item.enabled
        )));
    }
}
