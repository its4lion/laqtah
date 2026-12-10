#![cfg(unix)]

//! Installer fixtures never install packages, change existing permissions or start a GUI.
use std::{
    io::Write,
    os::unix::fs::{OpenOptionsExt, symlink},
    path::PathBuf,
    process::Command,
};

struct Fixture {
    root: PathBuf,
    tools: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(laqtah_media::library::new_clip_id());
        let tools = root.join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        for tool in ["dirname", "realpath", "install", "mkdir"] {
            symlink(format!("/usr/bin/{tool}"), tools.join(tool)).unwrap();
        }
        Self { root, tools }
    }
    fn executable(&self, name: &str) -> PathBuf {
        let path = self.tools.join(name);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o755)
            .open(&path)
            .unwrap();
        file.write_all(b"#!/bin/sh\nexit 0\n").unwrap();
        path
    }
    fn install(&self, prefix: &std::path::Path) -> Command {
        let mut command = Command::new("/bin/bash");
        command
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../../packaging/linux/install.sh"))
            .env("PATH", &self.tools)
            .env("PREFIX", prefix);
        command
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn a_staged_install_needs_no_cargo_and_has_an_absolute_space_safe_launcher() {
    let f = Fixture::new();
    for dependency in ["gpu-screen-recorder", "ffmpeg", "ffprobe"] {
        f.executable(dependency);
    }
    let binary = f.executable("release-laqtah");
    let prefix = f.root.join("Installed Laqtah α");
    let output = f.install(&prefix).env("LAQTAH_BINARY", &binary).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(std::fs::read(prefix.join("bin/laqtah")).unwrap(), std::fs::read(binary).unwrap());
    let desktop =
        std::fs::read_to_string(prefix.join("share/applications/laqtah.desktop")).unwrap();
    assert!(
        desktop.lines().any(|line| line == format!("Exec=\"{}/bin/laqtah\"", prefix.display()))
    );
    assert!(prefix.join("share/icons/hicolor/256x256/apps/laqtah.png").is_file());
}

#[test]
fn missing_dependencies_fail_before_installing_anything() {
    let f = Fixture::new();
    let prefix = f.root.join("must-not-exist");
    let output = f.install(&prefix).output().unwrap();
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("Missing runtime dependency: gpu-screen-recorder")
    );
    assert!(!prefix.exists());
}
