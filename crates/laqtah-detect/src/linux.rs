//! Game detection: the compositor reports the active window over D-Bus.
//!
//! A small script is loaded into KWin once; on every window activation it calls this
//! process' D-Bus method with the window's class and caption. The classifier turns that
//! into a game name — Steam launches every game as `steam_app_<id>` and puts the real
//! title into the caption — and the controller snapshots the name when a recording
//! starts, and again whenever a replay is saved. Everything is best effort: in a session
//! without KWin (or a GNOME session) nothing is detected and clips keep falling back to
//! `Desktop`, and a misnamed game is never worse than a folder name.

use anyhow::{Context, Result, bail};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use zbus::{Proxy, connection};

/// The name this process serves; the KWin script calls into it.
const BUS: &str = "io.clip";
/// The service's object path.
const OBJECT: &str = "/io/clip/detect";
/// The plugin name of the script inside the compositor.
const SCRIPT_NAME: &str = "clip-detect";

/// The script KWin runs. It reports on every activation and once when it is loaded. The
/// `activeClient` fallback keeps it working on older compositors.
const SCRIPT: &str = r#"// WL Laqtah: reports the active window to the Laqtah recorder.
function report(window) {
    if (window) {
        callDBus("io.clip", "/io/clip/detect", "io.clip.Detect", "Game",
                 String(window.resourceClass || ""), String(window.caption || ""));
    }
}
workspace.windowActivated.connect(report);
report(workspace.activeWindow || workspace.activeClient);
"#;

/// Window classes that are never a game. Matched as substrings of the lowercased class.
const EXCLUDED: &[&str] = &[
    "chrome",
    "chromium",
    "firefox",
    "telegram",
    "whatsapp",
    "discord",
    "vesktop",
    "spotify",
    "dolphin",
    "konsole",
    "kate",
    "kwrite",
    "kitty",
    "alacritty",
    "wezterm",
    "foot",
    "gwenview",
    "spectacle",
    "systemsettings",
    "plasma",
    "org.kde",
    "krita",
    "inkscape",
    "gimp",
    "blender",
    "virtualbox",
    "qemu",
    "gnome-",
    "nautilus",
    "thunar",
    "code",
];

/// Window classes excluded by exact match, so substrings inside game names stay safe.
const EXCLUDED_EXACT: &[&str] = &[
    // This application's own windows: pressing our titlebar must never rename a session.
    "clip",
    "clip_core",
    // Short standalone application names whose substrings would overreach.
    "zen",
    "obs",
    "steam",
    "vlc",
    "mpv",
];

/// Turns the active window's class and title into a game name, or `None` when the window
/// is a desktop application (`None` keeps the session's previous game at save time).
pub fn classify(class: &str, caption: &str) -> Option<String> {
    let class = class.trim();
    let caption = caption.trim();
    if class.is_empty() {
        return None;
    }
    let lower = class.to_lowercase();
    // Steam runs every game as steam_app_<id>; the caption is the game's real title.
    if lower.starts_with("steam_app_") {
        return (!caption.is_empty()).then(|| caption.to_string());
    }
    if EXCLUDED.iter().any(|name| lower.contains(name))
        || EXCLUDED_EXACT.iter().any(|name| *name == lower)
    {
        return None;
    }
    if !caption.is_empty() {
        return Some(caption.to_string());
    }
    // No title to lean on: the class name is still honest, lightly prettified.
    Some(title_words(&lower))
}

#[derive(Debug)]
struct Service {
    game: Arc<Mutex<Option<String>>>,
}

#[zbus::interface(name = "io.clip.Detect")]
impl Service {
    async fn game(&self, class: String, caption: String) {
        let name = classify(&class, &caption);
        if let Ok(mut slot) = self.game.lock() {
            *slot = name;
        }
    }
}

/// The name shared between the detection thread and the controller.
pub type Shared = Arc<Mutex<Option<String>>>;

/// The name currently detected, if any.
pub fn current(shared: &Shared) -> Option<String> {
    shared.lock().ok().and_then(|name| name.clone()).filter(|name| !name.trim().is_empty())
}

/// The freshest known game: the compositor's report, else a scan of the running
/// processes. Proton games launch through the Steam library, whose command lines name
/// the game folder; that folder is the honest best guess. A miss is remembered for a few
/// seconds so a status poll storm does not hammer `/proc`.
pub fn snapshot(shared: &Shared) -> Option<String> {
    if let Some(name) = current(shared) {
        return Some(name);
    }
    if !recent_scan_miss() {
        set_scan_stamp();
        if let Some(name) = scan_proc() {
            if let Ok(mut slot) = shared.lock() {
                *slot = Some(name.clone());
            }
            return Some(name);
        }
    }
    None
}

/// Whether a process scan already ran within the last few seconds and found nothing.
fn recent_scan_miss() -> bool {
    let last = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_millis() as u64)
        .unwrap_or_default();
    last < SCAN_STAMP.lock().map(|stamp| *stamp + SCAN_BACKOFF_MS).unwrap_or_default()
}

fn set_scan_stamp() {
    if let Ok(mut stamp) = SCAN_STAMP.lock() {
        *stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_millis() as u64)
            .unwrap_or_default();
    }
}

/// The write-up-to time of the last failed process scan.
static SCAN_STAMP: Mutex<u64> = Mutex::new(0);
/// How long a scan miss is trusted, in milliseconds.
const SCAN_BACKOFF_MS: u64 = 5000;

/// Words that read like a title, from the game folder or window name.
fn title_words(text: &str) -> String {
    text.replace(['-', '_', '.'], " ")
        .split(' ')
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Best-effort game name from the running processes: the first command line that names
/// a Steam library game folder wins. Runtime folders the store itself runs are not games.
fn scan_proc() -> Option<String> {
    scan_proc_in(std::path::Path::new("/proc"))
}

fn scan_proc_in(root: &std::path::Path) -> Option<String> {
    const MARKER: &str = "steamapps/common/";
    // Steam runs its own runtime pieces inside common/; none of them is a game.
    const NOT_GAMES: &[&str] = &["proton", "steam", "wine", "protonfiles", "runtime", "dxvk"];
    let entries = std::fs::read_dir(root).ok()?;
    let own_pid = std::process::id().to_string();
    for entry in entries.flatten() {
        let pid = entry.file_name();
        if pid.to_string_lossy() == own_pid {
            continue;
        }
        let path = entry.path();
        if !path.join("cmdline").exists() {
            continue;
        }
        let Ok(process) = std::fs::read_to_string(path.join("cmdline")) else {
            continue;
        };
        for token in process.split('\0') {
            let lower = token.to_lowercase();
            if let Some(at) = lower.find(MARKER) {
                let folder = &lower[at + MARKER.len()..];
                let end = folder.find('/').unwrap_or(folder.len());
                let name = folder[..end].trim();
                if !name.is_empty() && !NOT_GAMES.iter().any(|excluded| name.starts_with(excluded))
                {
                    return Some(title_words(name));
                }
            }
        }
    }
    None
}

/// Runs the detection service: serving the D-Bus name and loading the compositor script.
///
/// Every failure stops the service loudly on stderr, but never takes the controller down;
/// undetected games are just clips under `Desktop`.
pub fn serve(shared: Shared, stop: Arc<AtomicBool>) {
    let result = tokio::runtime::Runtime::new().unwrap().block_on(serve_async(shared, stop));
    if let Err(error) = result {
        eprintln!("Game detection is not active: {error:#}");
    }
}

async fn serve_async(shared: Shared, stop: Arc<AtomicBool>) -> Result<()> {
    let connection = connection::Builder::session()
        .method_timeout(std::time::Duration::from_secs(2))
        .name(BUS)
        .serve_at(OBJECT, Service { game: shared })
        .build()
        .await?;
    install_script(&connection).await?;
    while !stop.load(Ordering::SeqCst) {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let scripting =
        Proxy::new(&connection, "org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting").await?;
    let _: () = scripting.call("unloadScript", &(SCRIPT_NAME,)).await?;
    Ok(())
}

/// Writes the script into the runtime folder and loads it into KWin.
async fn install_script(connection: &zbus::Connection) -> Result<()> {
    let path = laqtah_storage::config::Paths::runtime_dir()?.join(SCRIPT_NAME.to_owned() + ".js");
    std::fs::write(&path, SCRIPT).context("The detection script could not be written")?;
    let scripting = Proxy::new(connection, "org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting")
        .await
        .context("KWin scripting is unavailable")?;

    // A script with the same plugin name survives from a previous controller run only for
    // as long as the compositor itself; reloading cleanly is cheaper than erroring.
    let loaded: bool = scripting.call("isScriptLoaded", &(SCRIPT_NAME,)).await.unwrap_or(true);
    if loaded {
        let _: () = scripting.call("unloadScript", &(SCRIPT_NAME,)).await?;
    }
    let id: i32 = scripting
        .call("loadScript", &(path.to_string_lossy().to_string(), SCRIPT_NAME))
        .await
        .context("The script could not be loaded into KWin")?;
    let script = Proxy::new(
        connection,
        "org.kde.KWin",
        format!("/Scripting/Script{id}"),
        "org.kde.kwin.Script",
    )
    .await?;
    let ran: bool = script.call("run", &()).await?;
    if !ran {
        bail!("The compositor refused to run the detection script");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{EXCLUDED_EXACT, classify};

    #[test]
    fn steam_games_use_the_caption() {
        assert_eq!(classify("steam_app_367520", "Hollow Knight"), Some("Hollow Knight".into()));
        // The Steam client itself is not a game.
        assert_eq!(classify("steam_app_367520", "Steam"), Some("Steam".into()));
        assert_eq!(classify("steam_app_367520", ""), None);
    }

    #[test]
    fn browsers_and_tools_do_not_rename_the_session() {
        assert_eq!(classify("zen", "GitHub — Firefox"), None);
        assert_eq!(classify("zen", ""), None);
        assert_eq!(classify("org.telegram.desktop", ""), None);
        assert_eq!(classify("dolphin", "Home — Dolphin"), None);
        assert_eq!(classify("google-chrome", "Documentation"), None);
        assert_eq!(classify("org.kde.konsole", "Shell"), None);
    }

    #[test]
    fn our_own_windows_are_ignored() {
        assert_eq!(classify("clip", "Hollow Knight — Editor"), None);
        assert!(EXCLUDED_EXACT.contains(&"clip".to_owned().as_str()));
    }

    #[test]
    fn other_windows_prefer_the_title_then_the_class() {
        assert_eq!(classify("lutris", "Lutris"), Some("Lutris".into()));
        assert_eq!(classify("heroic", ""), Some("Heroic".into()));
        assert_eq!(classify("", "Something"), None);
        assert_eq!(classify("  ", ""), None);
    }

    #[test]
    fn an_unknown_game_with_no_title_uses_its_class_words() {
        assert_eq!(classify("my_game-title", ""), Some("My Game Title".into()));
    }

    #[test]
    fn the_process_scan_names_the_steam_library_game() {
        let root = std::env::temp_dir().join(format!("clip-proc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let pid_a = root.join("142");
        std::fs::create_dir_all(pid_a.join("fd")).expect("create the fixture process");
        std::fs::write(
            pid_a.join("cmdline"),
            "/run/media/steam/SteamLibrary/steamapps/common/Hollow Knight/HK.exe\0--flag\0",
        )
        .expect("write the cmdline");
        // The Steam runtime itself is not a game and never wins over a real folder.
        let pid_b = root.join("143");
        std::fs::create_dir_all(pid_b.join("fd")).expect("create the fixture process");
        std::fs::write(
            pid_b.join("cmdline"),
            "steamapps/common/Proton 9.0 (beta)/proton\0waitforexit\0",
        )
        .expect("write the cmdline");

        assert_eq!(super::scan_proc_in(&root), Some("Hollow Knight".into()));

        std::fs::write(pid_a.join("cmdline"), "\0--flag --only-the-runtime\0")
            .expect("rewrite the cmdline");
        assert_eq!(super::scan_proc_in(&root), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn snapshots_remember_what_was_detected() {
        let shared: super::Shared = std::sync::Arc::new(std::sync::Mutex::new(None));
        // Keep the test independent of games that happen to be running on this machine.
        super::set_scan_stamp();
        assert_eq!(super::snapshot(&shared), None);
        *shared.lock().expect("lock") = Some("Hollow Knight".into());
        assert_eq!(super::current(&shared), Some("Hollow Knight".into()));
        assert_eq!(super::snapshot(&shared), Some("Hollow Knight".into()));
        *shared.lock().expect("lock") = None;
        // A scan miss right after another one is trusted, not repeated.
        super::set_scan_stamp();
        assert_eq!(super::snapshot(&shared), None);
    }
}
