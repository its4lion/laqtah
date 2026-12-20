//! Private D-Bus desktop fixtures. Never connect these services to the user's session bus.
use std::{
    collections::HashMap,
    io::{BufRead, BufReader},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};
use zbus::{OwnedObjectPath, OwnedVariant, Variant};

type MenuLayout = (i32, HashMap<String, OwnedVariant>, Vec<OwnedVariant>);

pub(super) struct Notification {
    pub id: u32,
    pub title: String,
    pub body: String,
    pub silent: bool,
    pub actions: Vec<String>,
}

struct Notifications {
    sent: tokio::sync::mpsc::Sender<Notification>,
    next_id: AtomicU32,
}

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Notifications {
    fn get_capabilities(&self) -> Vec<&str> {
        vec!["actions", "body", "body-markup"]
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "The freedesktop Notify wire method requires eight arguments"
    )]
    fn notify(
        &self,
        _application: &str,
        replaces_id: u32,
        _icon: &str,
        summary: &str,
        body: &str,
        actions: Vec<String>,
        hints: HashMap<String, OwnedVariant>,
        _expires: i32,
    ) -> u32 {
        let id = if replaces_id != 0 {
            replaces_id
        } else {
            self.next_id.fetch_add(1, Ordering::SeqCst)
        };
        let silent = hints
            .get("suppress-sound")
            .and_then(|value| bool::try_from(value).ok())
            .unwrap_or(false);
        self.sent
            .try_send(Notification {
                id,
                title: summary.into(),
                body: body.into(),
                silent,
                actions,
            })
            .unwrap();
        id
    }

    fn close_notification(&self, _id: u32) {}
}

struct Watcher {
    items: Arc<Mutex<Vec<String>>>,
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    fn register_status_notifier_item(&self, service: &str) {
        self.items.lock().unwrap().push(service.to_owned());
    }
    fn register_status_notifier_host(&self, _service: &str) {}
    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.items.lock().unwrap().clone()
    }
    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }
}

pub(super) struct Desktop {
    address: String,
    connection: zbus::Connection,
    runtime: tokio::runtime::Runtime,
    notifications: tokio::sync::mpsc::Receiver<Notification>,
    items: Arc<Mutex<Vec<String>>>,
    daemon: Daemon,
    root: PathBuf,
}

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Desktop {
    pub fn new() -> Self {
        let root = std::env::temp_dir().join(laqtah_media::library::new_clip_id());
        laqtah_storage::config::Paths::create_private_dir(&root).unwrap();
        let config = root.join("bus.conf");
        // No service directories: an absent portal/KWin service must not be auto-started
        // against the user's visible Wayland session by this private test bus.
        let xml = format!(
            r#"<busconfig>
<type>session</type><listen>unix:abstract=clip-test-{}</listen><auth>EXTERNAL</auth>
<policy context="default"><allow user="*"/><allow own="*"/>
<allow send_destination="*"/><allow receive_sender="*"/></policy>
</busconfig>"#,
            laqtah_media::library::new_clip_id()
        );
        std::fs::write(&config, xml).unwrap();
        let mut daemon = Daemon(
            Command::new("dbus-daemon")
                .arg(format!("--config-file={}", config.display()))
                .args(["--nofork", "--nopidfile", "--print-address=1"])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let mut address = String::new();
        BufReader::new(daemon.0.stdout.take().unwrap()).read_line(&mut address).unwrap();
        let address = address.trim().to_owned();
        assert!(address.starts_with("unix:"), "Private bus failed to start");
        let (sent, notifications) = tokio::sync::mpsc::channel(16);
        let items = Arc::new(Mutex::new(Vec::new()));
        // zbus runs the exported methods on the runtime that created the connection.
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let connection = runtime.block_on(async {
            zbus::connection::Builder::address(address.as_str())
                .method_timeout(Duration::from_secs(2))
                .name("org.freedesktop.Notifications")
                .name("org.kde.StatusNotifierWatcher")
                .serve_at(
                    "/org/freedesktop/Notifications",
                    Notifications { sent, next_id: AtomicU32::new(1) },
                )
                .serve_at("/StatusNotifierWatcher", Watcher { items: items.clone() })
                .build()
                .await
                .unwrap()
        });
        Self { address, connection, runtime, notifications, items, daemon, root }
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    fn item(&self, label: &str) -> Option<(String, OwnedObjectPath, i32, bool)> {
        let service = self.items.lock().unwrap().first()?.clone();
        self.runtime.block_on(async {
            let item = zbus::Proxy::new(
                &self.connection,
                service.as_str(),
                "/StatusNotifierItem",
                "org.kde.StatusNotifierItem",
            )
            .await
            .unwrap();
            let path: OwnedObjectPath = item.get_property("Menu").await.unwrap();
            let menu = zbus::Proxy::new(
                &self.connection,
                service.as_str(),
                path.as_str(),
                "com.canonical.dbusmenu",
            )
            .await
            .unwrap();
            // GetLayout carries the live protocol IDs. ksni's empty-ID GetGroupProperties
            // path returns internal indices after a layout rebuild, not those live IDs.
            let (_, layout): (u32, MenuLayout) = menu
                .call("GetLayout", &(0i32, -1i32, vec!["label", "enabled", "toggle-state"]))
                .await
                .unwrap();
            let mut pending = vec![layout];
            let mut found = None;
            while let Some((id, properties, children)) = pending.pop() {
                let name = properties.get("label").and_then(|value| <&str>::try_from(value).ok());
                let checked =
                    properties.get("toggle-state").and_then(|value| i32::try_from(value).ok())
                        == Some(1);
                if name == Some(label) {
                    found = Some((id, checked));
                    break;
                }
                pending
                    .extend(children.into_iter().map(|child| MenuLayout::try_from(child).unwrap()));
            }
            let (id, checked) = found?;
            drop(menu);
            drop(item);
            Some((service, path, id, checked))
        })
    }

    pub fn has_item(&self, label: &str) -> bool {
        self.item(label).is_some()
    }

    pub fn is_checked(&self, label: &str) -> bool {
        self.item(label).is_some_and(|(_, _, _, checked)| checked)
    }

    pub fn click(&self, label: &str) {
        for _ in 0..8 {
            let (service, path, id, _) =
                self.item(label).unwrap_or_else(|| panic!("Missing native tray item: {label}"));
            let result: zbus::Result<()> = self.runtime.block_on(async {
                let menu = zbus::Proxy::new(
                    &self.connection,
                    service.as_str(),
                    path.as_str(),
                    "com.canonical.dbusmenu",
                )
                .await?;
                menu.call("Event", &(id, "clicked", Variant::from(0i32), 0u32)).await
            });
            match result {
                Ok(()) => return,
                // A layout update invalidates old menu IDs. Retry only the explicit
                // pre-dispatch rejection, never a timeout that may have run an action.
                Err(zbus::Error::MethodError(name, Some(detail), _))
                    if name.as_str() == "org.freedesktop.DBus.Error.InvalidArgs"
                        && detail == "id not found" =>
                {
                    continue;
                }
                Err(error) => panic!("Native tray action {label:?} failed: {error}"),
            }
        }
        panic!("Native tray layout kept changing before {label:?} could be dispatched");
    }

    pub fn next_notification(&mut self) -> Notification {
        self.runtime.block_on(async {
            tokio::select! {
                notification = self.notifications.recv() => notification.unwrap(),
                _ = tokio::time::sleep(Duration::from_secs(5)) => panic!("Native notification did not arrive"),
            }
        })
    }

    pub fn activate_notification(&self, id: u32) {
        self.runtime
            .block_on(self.connection.emit_signal(
                None::<&str>,
                "/org/freedesktop/Notifications",
                "org.freedesktop.Notifications",
                "ActionInvoked",
                &(id, "default"),
            ))
            .unwrap();
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        let _ = self.daemon.0.kill();
        let _ = self.daemon.0.wait();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
