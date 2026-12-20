//! Resolves the bundled FFmpeg sidecars.
//!
//! Linux installs FFmpeg on `PATH`. The Windows package stages `ffmpeg.exe` and `ffprobe.exe`
//! next to `laqtah.exe` and deliberately does not modify the user's `PATH`, so a bare
//! `Command::new("ffmpeg")` cannot find them on a clean install. Every media command goes
//! through these helpers instead.

#[cfg(any(windows, test))]
use std::path::{Path, PathBuf};

/// The FFmpeg executable for this platform.
pub fn ffmpeg() -> String {
    sidecar(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" })
}

/// The FFprobe executable for this platform.
pub fn ffprobe() -> String {
    sidecar(if cfg!(windows) { "ffprobe.exe" } else { "ffprobe" })
}

fn sidecar(name: &str) -> String {
    #[cfg(windows)]
    {
        if let Ok(executable) = std::env::current_exe()
            && let Some(directory) = executable.parent()
            && let Some(path) = sibling(directory, name)
        {
            return path.to_string_lossy().into_owned();
        }
    }
    name.to_string()
}

/// Returns the sibling path only when the file exists; never trusts a directory alone.
#[cfg(any(windows, test))]
fn sibling(directory: &Path, name: &str) -> Option<PathBuf> {
    let path = directory.join(name);
    path.is_file().then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "laqtah-tools-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn a_sibling_sidecar_is_only_used_when_the_file_exists() {
        let directory = temp_dir("present");
        assert!(sibling(&directory, "ffmpeg").is_none());
        let tool = directory.join("ffmpeg");
        std::fs::write(&tool, b"fixture").unwrap();
        assert_eq!(sibling(&directory, "ffmpeg"), Some(tool));
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn the_platform_names_never_fall_back_to_a_different_tool() {
        assert!(ffmpeg().ends_with(if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" }));
        assert!(ffprobe().ends_with(if cfg!(windows) { "ffprobe.exe" } else { "ffprobe" }));
    }
}
