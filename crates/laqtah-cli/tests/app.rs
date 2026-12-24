//! Smoke tests for the shipped Laqtah entry points.
use laqtah_storage::config::Paths;
use std::{path::PathBuf, process::Command};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(laqtah_media::library::new_clip_id());
        Paths::create_private_dir(&root).unwrap();
        Self(root)
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_laqtah"));
        command
            .env("LAQTAH_RUNTIME_DIR", self.0.join("runtime"))
            .env("LAQTAH_CONFIG_DIR", self.0.join("config"))
            .env("XDG_CACHE_HOME", self.0.join("cache"))
            .env("XDG_STATE_HOME", self.0.join("state"))
            .env("XDG_VIDEOS_DIR", self.0.join("videos"));
        command
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_editor_scene_renders_without_starting_a_window_or_recorder() {
    let fixture = Fixture::new();
    let snapshot = fixture.0.join("editor.png");
    let output = fixture
        .command()
        .arg("--snap")
        .arg(&snapshot)
        .args(["--scene", "editor", "--size", "760x520", "--scale", "1"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(image::image_dimensions(snapshot).unwrap(), (760, 520));
    assert!(!fixture.0.join("runtime").exists());
}

#[test]
#[ignore = "records a few seconds of a real display, with no audio sources"]
fn the_gsr_selftest_saves_repeated_video_only_replays() {
    let fixture = Fixture::new();
    let target = std::env::var("LAQTAH_TEST_CAPTURE_TARGET")
        .expect("Set LAQTAH_TEST_CAPTURE_TARGET to an explicit monitor ID");
    let output = fixture
        .command()
        .args(["selftest", "--target", &target, "--early-save-after", "3", "--warmup", "2"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!fixture.0.join("runtime/gsr.sock").exists());
}
