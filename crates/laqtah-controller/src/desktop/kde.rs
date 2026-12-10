//! KDE's own shortcut registry (`org.kde.kglobalaccel`).
//!
//! Plasma's desktop portal exposes GlobalShortcuts but refuses requests without a parent
//! window, so the save key never binds through it. KDE's registry is the same store the
//! desktop's Shortcuts page edits: it registers the action, assigns the key, and reports
//! presses here.

use super::*;
use anyhow::{Context, bail};
use std::time::Duration;

const SERVICE: &str = "org.kde.kglobalaccel";
const PATH: &str = "/kglobalaccel";
const IFACE: &str = "org.kde.KGlobalAccel";
const COMPONENT: &str = "laqtah";
const FRIENDLY: &str = "Laqtah";

/// Qt's shortcut bits: `QKeySequence` packs the modifiers above the key.
const SHIFT: i32 = 0x0200_0000;
const CTRL: i32 = 0x0400_0000;
const ALT: i32 = 0x0800_0000;
const META: i32 = 0x1000_0000;
/// `Qt::Key_F1`.
const F1: i32 = 0x0100_0030;
/// `KGlobalAccel::SetPresent | KGlobalAccel::IsDefault`. Without `SetPresent`, an action
/// that already has a shortcut keeps it and the new keys are ignored.
const SET_DEFAULT: u32 = 0x6;

/// The registrations KDE actually accepted plus a readable per-key failure summary.
pub struct Bound {
    pub bindings: Vec<SaveShortcut>,
    pub error: Option<String>,
}

/// Whether this desktop is Plasma, whose portal needs the native registry.
pub fn is_kde() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP")
        .is_ok_and(|desktop| desktop.split(':').any(|part| part.eq_ignore_ascii_case("KDE")))
}

/// The stable action name for one binding. The index is the position in the configured list.
pub fn action_name(index: usize) -> String {
    format!("save-replay-{index}")
}

/// The four-part KGlobalAccel action id: component, action, component label, action label.
pub fn action_id(index: usize) -> Vec<String> {
    vec![COMPONENT.to_string(), action_name(index), FRIENDLY.to_string(), action_label(index)]
}

fn action_label(index: usize) -> String {
    format!("Save replay {} in Laqtah", index + 1)
}

/// Registers every save binding and assigns its key. A conflict on one key does not discard
/// the others; the failing trigger is named in `Bound::error`.
pub fn bind(bindings: &[SaveShortcut]) -> Result<Bound> {
    let mut parsed = Vec::new();
    let mut errors = Vec::new();
    for (index, shortcut) in bindings.iter().enumerate() {
        match parse_keys(&shortcut.trigger) {
            Ok(keys) => parsed.push((index, shortcut.clone(), keys)),
            Err(error) => errors.push(format!("{}: {error:#}", shortcut.trigger)),
        }
    }
    let runtime = tokio::runtime::Runtime::new().context("KDE shortcuts need a runtime")?;
    let (accepted, refused) = runtime.block_on(async move {
        let connection =
            zbus::Connection::session().await.context("KDE shortcuts are unavailable")?;
        let proxy = zbus::Proxy::new(&connection, SERVICE, PATH, IFACE)
            .await
            .context("KDE shortcuts are unavailable")?;
        let mut accepted = Vec::new();
        let mut refused = Vec::new();
        for (index, shortcut, keys) in parsed {
            let action = action_id(index);
            if let Err(error) = proxy.call_method("doRegister", &(action.clone(),)).await {
                refused.push(format!(
                    "{}: KDE did not register the action ({error})",
                    shortcut.trigger
                ));
                continue;
            }
            let reply = match proxy.call_method("setShortcut", &(action, keys, SET_DEFAULT)).await {
                Ok(reply) => reply,
                Err(error) => {
                    refused.push(format!("{}: KDE refused the key ({error})", shortcut.trigger));
                    continue;
                }
            };
            let assigned: Vec<i32> = reply.body().deserialize().unwrap_or_default();
            if assigned.is_empty() {
                refused.push(format!(
                    "{}: KDE refused the key; it may already belong to another app",
                    shortcut.trigger
                ));
                continue;
            }
            accepted.push(SaveShortcut::new(format_keys(&assigned), shortcut.seconds));
        }
        Ok::<_, anyhow::Error>((accepted, refused))
    })?;
    errors.extend(refused);
    Ok(Bound {
        bindings: accepted,
        error: (!errors.is_empty())
            .then(|| format!("Some save keys were not registered: {}", errors.join("; "))),
    })
}

/// Listens for presses of every registered action until `stop` is set.
pub fn listen(
    controller: Weak<Controller>,
    stop: Arc<AtomicBool>,
    requested: Vec<SaveShortcut>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("kde-shortcut".into())
        .spawn(move || {
            let dispatch: Vec<(String, Option<u32>)> = requested
                .iter()
                .enumerate()
                .map(|(index, shortcut)| (action_name(index), shortcut.seconds))
                .collect();
            let Ok(runtime) = tokio::runtime::Runtime::new() else { return };
            runtime.block_on(async move {
                use futures_util::StreamExt;
                let Ok(connection) = zbus::Connection::session().await else { return };
                let Ok(proxy) = zbus::Proxy::new(
                    &connection,
                    SERVICE,
                    "/component/laqtah",
                    "org.kde.kglobalaccel.Component",
                )
                .await
                else {
                    return;
                };
                let Ok(mut pressed) = proxy.receive_signal("globalShortcutPressed").await else {
                    return;
                };
                while !stop.load(Ordering::Relaxed) {
                    let message = tokio::select! {
                        message = pressed.next() => message,
                        _ = tokio::time::sleep(Duration::from_millis(200)) => None,
                    };
                    let Some(message) = message else { continue };
                    let Ok((_component, action, _timestamp)) =
                        message.body().deserialize::<(String, String, i64)>()
                    else {
                        continue;
                    };
                    let Some((_, seconds)) = dispatch.iter().find(|(name, _)| name == &action)
                    else {
                        continue;
                    };
                    let seconds = seconds.map(u64::from);
                    let Some(controller) = controller.upgrade() else { return };
                    let request = SaveRequest {
                        request_id: format!("kde-{}", laqtah_media::library::unix_millis()),
                        seconds,
                    };
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = controller.handle(Command::SaveClip { request });
                    })
                    .await;
                }
                // The controller stops the old listener before it binds the replacement list,
                // so removing these actions cannot race the new registration.
                if let Ok(proxy) = zbus::Proxy::new(&connection, SERVICE, PATH, IFACE).await {
                    for (name, _) in &dispatch {
                        let _ = proxy.call_method("unregister", &(COMPONENT, name.as_str())).await;
                    }
                }
            });
        })
        .expect("KDE shortcut listener")
}

/// `CTRL+SHIFT+F8` → one Qt key sequence.
fn parse_keys(trigger: &str) -> Result<Vec<i32>> {
    let mut modifiers = 0;
    let mut key = None;
    for part in trigger.split('+').map(|part| part.trim().to_ascii_uppercase()) {
        match part.as_str() {
            "" => {}
            "CTRL" | "CONTROL" => modifiers |= CTRL,
            "SHIFT" => modifiers |= SHIFT,
            "ALT" | "OPTION" => modifiers |= ALT,
            "SUPER" | "LOGO" | "META" | "WIN" => modifiers |= META,
            other => key = Some(parse_key(other)?),
        }
    }
    let key = key.with_context(|| format!("{trigger} names no key"))?;
    Ok(vec![modifiers | key])
}

fn parse_key(name: &str) -> Result<i32> {
    if let Some(number) = name.strip_prefix('F').and_then(|number| number.parse::<i32>().ok())
        && (1..=35).contains(&number)
    {
        return Ok(F1 + number - 1);
    }
    let mut characters = name.chars();
    if let (Some(character), None) = (characters.next(), characters.next())
        && character.is_ascii_alphanumeric()
    {
        return Ok(character.to_ascii_uppercase() as i32);
    }
    bail!("{name} is not a key Laqtah can bind")
}

fn format_keys(keys: &[i32]) -> String {
    let Some(&sequence) = keys.first() else { return String::new() };
    let mut parts = Vec::new();
    if sequence & CTRL != 0 {
        parts.push("Ctrl".to_string());
    }
    if sequence & ALT != 0 {
        parts.push("Alt".to_string());
    }
    if sequence & SHIFT != 0 {
        parts.push("Shift".to_string());
    }
    if sequence & META != 0 {
        parts.push("Super".to_string());
    }
    parts.push(key_label(sequence & !(SHIFT | CTRL | ALT | META)));
    parts.join("+")
}

fn key_label(key: i32) -> String {
    if (F1..=F1 + 34).contains(&key) {
        return format!("F{}", key - F1 + 1);
    }
    if (i32::from(b'0')..=i32::from(b'9')).contains(&key)
        || (i32::from(b'A')..=i32::from(b'Z')).contains(&key)
    {
        return char::from_u32(key as u32).unwrap_or('?').to_string();
    }
    format!("Key {key}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_save_key_round_trips_through_qt_key_sequences() {
        let keys = parse_keys("CTRL+SHIFT+F8").unwrap();
        assert_eq!(keys, vec![CTRL | SHIFT | (F1 + 7)]);
        assert_eq!(format_keys(&keys), "Ctrl+Shift+F8");
    }

    #[test]
    fn super_is_spelled_the_same_way_every_time() {
        assert_eq!(format_keys(&parse_keys("LOGO+F10").unwrap()), "Super+F10");
        assert_eq!(format_keys(&parse_keys("super+a").unwrap()), "Super+A");
    }

    #[test]
    fn each_binding_gets_a_stable_unique_action_id() {
        assert_eq!(action_name(0), "save-replay-0");
        assert_eq!(action_name(5), "save-replay-5");
        assert_ne!(action_name(1), action_name(2));
        let id = action_id(2);
        assert_eq!(id[0], "laqtah");
        assert_eq!(id[1], "save-replay-2");
        assert_eq!(id[3], "Save replay 3 in Laqtah");
    }
}
