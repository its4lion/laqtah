//! Per-user XDG autostart for the background recorder.
//!
//! The entry runs `laqtah controller run`, which owns the recorder, tray and notifications but
//! never opens a window. Logging in therefore cannot create a second visible Laqtah window.
//! Enabling and disabling only touches this application's entry; other autostart files are left
//! alone.

use anyhow::{Context, Result};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// The one autostart entry Laqtah owns.
const ENTRY: &str = "laqtah.desktop";

/// Adds or removes the per-user XDG autostart entry.
pub fn set_autostart(enabled: bool) -> Result<()> {
    let config_home = config_home()?;
    let exe = std::env::current_exe().context("Could not find the Laqtah executable")?;
    apply(&config_home, &exe, enabled)
}

fn config_home() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("XDG_CONFIG_HOME") {
        return Ok(PathBuf::from(path));
    }
    std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join(".config"))
        .context("Neither XDG_CONFIG_HOME nor HOME is set")
}

fn entry_path(config_home: &Path) -> PathBuf {
    config_home.join("autostart").join(ENTRY)
}

fn apply(config_home: &Path, exe: &Path, enabled: bool) -> Result<()> {
    let path = entry_path(config_home);
    if !enabled {
        return match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error).with_context(|| {
                format!("Could not remove the autostart entry {}", path.display())
            }),
        };
    }

    let parent = path.parent().context("Missing autostart folder")?;
    fs::create_dir_all(parent)
        .with_context(|| format!("Could not create the autostart folder {}", parent.display()))?;
    let body = entry_contents(exe)?;
    let temp = parent.join(format!(".{ENTRY}.{}.tmp", std::process::id()));
    let result = (|| -> Result<()> {
        fs::write(&temp, body)?;
        fs::rename(&temp, &path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result.with_context(|| format!("Could not write the autostart entry {}", path.display()))
}

fn entry_contents(exe: &Path) -> Result<String> {
    let exe = exe.to_str().context("The Laqtah executable path is not valid UTF-8")?;
    Ok(format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Laqtah\n\
         Comment=Start the Laqtah recorder and tray in the background\n\
         Exec={} controller run\n\
         Icon=laqtah\n\
         Terminal=false\n\
         StartupNotify=false\n\
         X-GNOME-Autostart-enabled=true\n",
        quote_exec_argument(exe)
    ))
}

/// Quotes one `Exec` argument for the desktop-entry format. The executable path may contain
/// spaces and is the only argument here; the fixed `controller run` words need no quoting.
fn quote_exec_argument(argument: &str) -> String {
    let mut quoted = String::with_capacity(argument.len() + 2);
    quoted.push('"');
    for character in argument.chars() {
        match character {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '`' => quoted.push_str("\\`"),
            '$' => quoted.push_str("\\$"),
            '%' => quoted.push_str("%%"),
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enabling_writes_a_quiet_controller_entry_and_disabling_removes_it() {
        let root = std::env::temp_dir().join(laqtah_storage::storage::new_clip_id());
        let exe = Path::new("/opt/Laqtah App/laqtah");

        apply(&root, exe, true).unwrap();
        let path = entry_path(&root);
        assert_eq!(path, root.join("autostart").join(ENTRY));
        let body = fs::read_to_string(&path).unwrap();
        assert!(body.contains("Exec=\"/opt/Laqtah App/laqtah\" controller run"), "{body}");
        assert!(body.contains("Terminal=false"), "{body}");
        assert!(body.contains("StartupNotify=false"), "{body}");
        assert!(body.contains("X-GNOME-Autostart-enabled=true"), "{body}");
        assert!(!body.contains("--page"), "login must not open the interface");

        apply(&root, exe, true).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), body);

        apply(&root, exe, false).unwrap();
        assert!(!path.exists());
        apply(&root, exe, false).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn exec_paths_are_escaped_and_percent_codes_are_literal() {
        assert_eq!(quote_exec_argument("/usr/bin/laqtah"), "\"/usr/bin/laqtah\"");
        assert_eq!(quote_exec_argument("/tmp/a 100%/laqtah"), "\"/tmp/a 100%%/laqtah\"");
        assert_eq!(quote_exec_argument("/tmp/a\"b/laqtah"), "\"/tmp/a\\\"b/laqtah\"");
    }
}
