//! KDE/Wayland integrations live in the controller, not in the editor process.
use crate::controller::Controller;
use anyhow::{Context, Result};
use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
use futures_util::StreamExt;
use laqtah_contract::*;
use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicBool, AtomicU8, Ordering},
};
mod autostart;
mod kde;
mod notifications;
mod tray;
pub use autostart::set_autostart;
pub(crate) use notifications::{Feedback, Notice};
pub use tray::tray;

/// The stable D-Bus action id for one save binding.
pub(crate) fn binding_id(index: usize) -> String {
    format!("save-replay-{index}")
}

/// The index encoded in a binding id, or `None` for another application's shortcut.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn binding_index(id: &str) -> Option<usize> {
    id.strip_prefix("save-replay-")?.parse().ok()
}

pub struct Shortcut {
    stop: Arc<AtomicBool>,
    // 0: accepted but not committed, 1: active, 2: closed/replaced.
    activation: Arc<AtomicU8>,
    bindings: Vec<SaveShortcut>,
    error: Option<String>,
    /// The KDE listener is joined after the stop flag so its action ids are unregistered before
    /// a replacement binding starts.
    listener: Option<std::thread::JoinHandle<()>>,
}

impl Shortcut {
    pub(crate) fn bindings(&self) -> &[SaveShortcut] {
        &self.bindings
    }

    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Commit only after the controller still wants this registration.
    pub(crate) fn activate(&self) -> Result<()> {
        self.activation.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst).map_err(
            |_| anyhow::anyhow!("Desktop closed the shortcut session before it could be activated"),
        )?;
        Ok(())
    }
}

impl Drop for Shortcut {
    fn drop(&mut self) {
        self.activation.store(2, Ordering::SeqCst);
        self.stop.store(true, Ordering::Relaxed);
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
    }
}

async fn shortcut_portal() -> Result<GlobalShortcuts> {
    use ashpd::zbus;

    let connection = zbus::Connection::session().await?;
    if !ashpd::is_sandboxed() {
        let registry = zbus::Proxy::new(
            &connection,
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.host.portal.Registry",
        )
        .await?;
        let options = std::collections::HashMap::<&str, zbus::zvariant::Value<'_>>::new();
        // The portal accepts the installed laqtah.desktop basename. Register it on
        // this connection before making any GlobalShortcuts calls.
        let registration: Result<(), zbus::Error> =
            registry.call("Register", &("laqtah", options)).await;
        match registration {
            Ok(()) => {}
            // Older portals can bind host shortcuts without the registry.
            Err(zbus::Error::MethodError(name, _, _))
                if matches!(
                    name.as_str(),
                    "org.freedesktop.DBus.Error.UnknownMethod"
                        | "org.freedesktop.DBus.Error.UnknownInterface"
                ) => {}
            Err(error) => {
                return Err(error).context("Could not identify Laqtah to the desktop portal");
            }
        }
    }
    Ok(GlobalShortcuts::with_connection(connection).await?)
}

/// Registers every configured save key. An empty list is a no-op.
pub fn shortcut(
    status: Arc<Mutex<DesktopStatus>>,
    controller: Weak<Controller>,
    stop: Arc<AtomicBool>,
    configure: bool,
    requested: Vec<SaveShortcut>,
) -> Result<Shortcut> {
    if requested.is_empty() {
        return Ok(Shortcut {
            stop,
            activation: Arc::new(AtomicU8::new(0)),
            bindings: Vec::new(),
            error: None,
            listener: None,
        });
    }
    let cancel = stop.clone();
    let activation = Arc::new(AtomicU8::new(0));
    let enabled = activation.clone();
    // Plasma's portal refuses GlobalShortcuts requests made without a parent window, so its
    // own registry is the binding that actually works there (and the one its Shortcuts page
    // edits). Other desktops keep the portal.
    if kde::is_kde() {
        let outcome = kde::bind(&requested)?;
        let listener = kde::listen(controller, stop.clone(), requested.clone());
        return Ok(Shortcut {
            stop,
            activation: Arc::new(AtomicU8::new(0)),
            bindings: outcome.bindings,
            error: outcome.error,
            listener: Some(listener),
        });
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let thread = std::thread::Builder::new().name("global-shortcut".into()).spawn(move || {
        tokio::runtime::Runtime::new().unwrap().block_on(async move {
            let result: Result<()> = async {
                let proxy = shortcut_portal().await?;
                let session = proxy.create_session(Default::default()).await?;
                let run: Result<()> = async {
                    let session_path = serde_json::to_value(&session)?
                        .as_str()
                        .context("Missing shortcut session identity")?
                        .to_owned();
                    let shortcuts: Vec<NewShortcut> = requested
                        .iter()
                        .enumerate()
                        .map(|(index, shortcut)| {
                            NewShortcut::new(
                                binding_id(index),
                                shortcut_title(shortcut.seconds),
                            )
                            .preferred_trigger(Some(shortcut.trigger.as_str()))
                        })
                        .collect();
                    let response = tokio::select! {
                        res = proxy.bind_shortcuts(
                            &session,
                            &shortcuts,
                            None,
                            Default::default(),
                        ) => {
                            match res {
                                Ok(bound) => bound.response().map_err(|error| {
                                    let keys = requested
                                        .iter()
                                        .map(|shortcut| shortcut.trigger.as_str())
                                        .collect::<Vec<_>>()
                                        .join(", ");
                                    anyhow::anyhow!(
                                        "{error}. The desktop refused {keys}; a key may already be in use by another application. Choose another key, or assign one in Desktop shortcuts"
                                    )
                                }),
                                Err(error) => Err(anyhow::Error::from(error)),
                            }
                        }
                        _ = async {
                            while !cancel.load(Ordering::Relaxed) {
                                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                            }
                        } => Err(anyhow::anyhow!("Shortcut setup cancelled")),
                    };
                    let response = match response {
                        Ok(response) => response,
                        Err(error) => {
                            return Err(error);
                        }
                    };
                    let mut bound = Vec::new();
                    let mut errors = Vec::new();
                    for (index, shortcut) in requested.iter().enumerate() {
                        let id = binding_id(index);
                        match response.shortcuts().iter().find(|bound| bound.id() == id) {
                            Some(accepted) => {
                                let trigger = accepted.trigger_description().trim();
                                bound.push(SaveShortcut::new(
                                    if trigger.is_empty() {
                                        shortcut.trigger.clone()
                                    } else {
                                        trigger.to_owned()
                                    },
                                    shortcut.seconds,
                                ));
                            }
                            None => errors.push(format!(
                                "The desktop did not accept {}",
                                shortcut.trigger
                            )),
                        }
                    }
                    let mut activated = proxy.receive_activated().await?;
                    let mut changed = proxy.receive_shortcuts_changed().await?;
                    let mut closed = session.receive_closed().await?;
                    if configure && proxy.version() >= 2 {
                        proxy.configure_shortcuts(&session, None, Default::default()).await?;
                    }
                    let _ = tx.send(Ok((bound.clone(), errors_message(&errors))));
                    // The desktop can emit the new binding as soon as the editor opens.
                    // Wait for commit before reading any queued shortcut signals.
                    while enabled.load(Ordering::SeqCst) == 0 && !cancel.load(Ordering::Relaxed) {
                        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                    }
                    let mut active: Vec<(String, SaveShortcut)> = requested
                        .iter()
                        .enumerate()
                        .map(|(index, shortcut)| (binding_id(index), shortcut.clone()))
                        .collect();
                    while !cancel.load(Ordering::Relaxed) {
                        enum Event {
                            Activate(String),
                            Changed(Vec<(String, String)>),
                            Closed,
                            Tick,
                        }
                        let event = tokio::select! {
                            a = activated.next() => {
                                a.map(|a| {
                                    if a.session_handle().as_str() == session_path {
                                        Event::Activate(a.shortcut_id().into())
                                    } else {
                                        Event::Tick
                                    }
                                })
                                .unwrap_or(Event::Closed)
                            }
                            c = changed.next() => {
                                c.map(|c| {
                                    if c.session_handle().as_str() != session_path {
                                        return Event::Tick;
                                    }
                                    Event::Changed(
                                        c.shortcuts()
                                            .iter()
                                            .map(|s| {
                                                (
                                                    s.id().into(),
                                                    s.trigger_description().into(),
                                                )
                                            })
                                            .collect(),
                                    )
                                })
                                .unwrap_or(Event::Closed)
                            }
                            _ = closed.next() => Event::Closed,
                            _ = tokio::time::sleep(std::time::Duration::from_millis(200)) => Event::Tick,
                        };
                        if matches!(event, Event::Closed) {
                            anyhow::bail!(
                                "Desktop closed the shortcut session; register the key again"
                            );
                        }
                        if enabled.load(Ordering::SeqCst) != 1 {
                            continue;
                        }
                        match event {
                            Event::Activate(id) => {
                                let Some((_, shortcut)) =
                                    active.iter().find(|(bound_id, _)| bound_id == &id)
                                else {
                                    continue;
                                };
                                let seconds = shortcut.seconds.map(u64::from);
                                if let Some(c) = controller.upgrade() {
                                    let _ = tokio::task::spawn_blocking(move || {
                                        c.handle(Command::SaveClip {
                                            request: SaveRequest {
                                                request_id: format!(
                                                    "shortcut-{}",
                                                    laqtah_media::library::unix_millis()
                                                ),
                                                seconds,
                                            },
                                        })
                                    })
                                    .await;
                                }
                            }
                            Event::Changed(values) => {
                                let mut updates = Vec::new();
                                for (id, trigger) in values {
                                    let Some((_, shortcut)) =
                                        active.iter_mut().find(|(bound_id, _)| bound_id == &id)
                                    else {
                                        continue;
                                    };
                                    let trigger = trigger.trim();
                                    if trigger.is_empty() {
                                        updates.push((shortcut.trigger.clone(), None));
                                    } else if !shortcut.same_trigger(trigger) {
                                        updates.push((shortcut.trigger.clone(), Some(trigger.to_owned())));
                                    }
                                }
                                if updates.is_empty() {
                                    continue;
                                }
                                for (old, new) in updates {
                                    if let Some(new) = new {
                                        if let Some((_, shortcut)) =
                                            active.iter_mut().find(|(_, s)| s.same_trigger(&old))
                                        {
                                            shortcut.trigger = new;
                                        }
                                    } else {
                                        active.retain(|(_, shortcut)| {
                                            !shortcut.same_trigger(&old)
                                        });
                                    }
                                }
                                let persisted: Vec<SaveShortcut> = active
                                    .iter()
                                    .map(|(_, shortcut)| shortcut.clone())
                                    .filter(|shortcut| !shortcut.trigger.trim().is_empty())
                                    .collect();
                                if let Ok(mut s) = status.lock()
                                    && enabled.load(Ordering::SeqCst) == 1
                                {
                                    s.set_shortcuts(persisted.clone());
                                    s.shortcut_disabled = persisted.is_empty();
                                    s.shortcut_error = errors_message(&errors);
                                }
                                let _ = laqtah_storage::shortcuts::StoredShortcuts::update(
                                    |stored| {
                                        stored.replace(persisted);
                                        Ok(())
                                    },
                                );
                            }
                            _ => {}
                        }
                    }
                    Ok(())
                }
                .await;
                let _ = session.close().await;
                run?;
                Ok(())
            }
            .await;
            let was_active = enabled.swap(2, Ordering::SeqCst) == 1;
            if let Err(error) = result {
                let message = format!("Global shortcut unavailable: {error:#}");
                if was_active
                    && let Ok(mut s) = status.lock() {
                        s.shortcut_error = Some(message.clone());
                        s.shortcut = None;
                    }
                let _ = tx.send(Err(message));
            }
        })
    })?;
    match rx.recv_timeout(std::time::Duration::from_secs(300)) {
        Ok(Ok((bindings, error))) => {
            Ok(Shortcut { stop, activation, bindings, error, listener: Some(thread) })
        }
        Ok(Err(e)) => {
            stop.store(true, Ordering::Relaxed);
            let _ = thread.join();
            anyhow::bail!(e);
        }
        Err(_) => {
            stop.store(true, Ordering::Relaxed);
            let _ = thread.join();
            anyhow::bail!("Shortcut permission request timed out");
        }
    }
}

fn errors_message(errors: &[String]) -> Option<String> {
    (!errors.is_empty()).then(|| format!("Some save keys were not accepted: {}", errors.join("; ")))
}

fn shortcut_title(seconds: Option<u32>) -> String {
    match seconds {
        Some(seconds) => format!("Save the last {seconds} s replay in Laqtah"),
        None => "Save the replay in Laqtah".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_closed_shortcut_cannot_be_committed_as_a_working_key() {
        let stop = Arc::new(AtomicBool::new(false));
        let handle = Shortcut {
            stop: stop.clone(),
            activation: Arc::new(AtomicU8::new(2)),
            bindings: vec![SaveShortcut::new("unused", None)],
            error: None,
            listener: None,
        };
        assert!(handle.activate().is_err());
        drop(handle);
        assert!(stop.load(Ordering::SeqCst));
    }

    #[test]
    fn binding_ids_are_stable_unique_and_map_back_to_their_index() {
        assert_eq!(binding_id(0), "save-replay-0");
        assert_eq!(binding_id(7), "save-replay-7");
        assert_eq!(binding_index("save-replay-3"), Some(3));
        assert_eq!(binding_index("another-app"), None);
        assert_ne!(binding_id(1), binding_id(2));
        let bindings = [
            SaveShortcut::new("CTRL+SHIFT+F8", None),
            SaveShortcut::new("CTRL+SHIFT+F9", Some(30)),
            SaveShortcut::new("CTRL+SHIFT+F10", Some(60)),
        ];
        let seconds: Vec<_> = (0..bindings.len())
            .map(|index| {
                let id = binding_id(index);
                let slot = binding_index(&id).unwrap();
                bindings[slot].seconds
            })
            .collect();
        assert_eq!(seconds, vec![None, Some(30), Some(60)]);
    }
}
