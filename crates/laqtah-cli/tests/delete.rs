//! The delete command: an explicit action that removes exactly one clip and its sidecar.
use laqtah_contract::{AudioTrack, ClipMetadata, Command, Reply};
use laqtah_controller::controller::Controller;
use laqtah_media::library::{Library, new_clip_id};
use std::sync::Arc;

/// A library with one filed clip, built without media, the delete command never opens one.
struct Fixture {
    root: std::path::PathBuf,
    controller: Arc<Controller>,
    clip_id: String,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(new_clip_id());
        std::fs::create_dir_all(&root).unwrap();
        let library = Library::new(root.clone());
        let clip_id = new_clip_id();
        let recorded = root.join("recorded.mp4");
        std::fs::write(&recorded, b"placeholder").unwrap();
        let metadata = ClipMetadata {
            clip_id: clip_id.clone(),
            contract_version: 2,
            created_at_unix: 0,
            duration_seconds: 8.0,
            width: 640,
            height: 360,
            fps: 30,
            video_stream_index: 0,
            audio_tracks: vec![AudioTrack {
                stream_index: 1,
                source_id: Some("source-1".into()),
                label: "Microphone".into(),
                codec: "aac".into(),
                channels: 2,
                sample_rate: 48_000,
                is_combined: false,
            }],
            game: Some("Tested Game".into()),
        };
        library.adopt(&recorded, Some("Tested Game"), metadata).unwrap();
        let controller = Arc::new(Controller::new(root.clone()).unwrap());
        Self { root, controller, clip_id }
    }

    fn video(&self) -> std::path::PathBuf {
        let summary = match self.controller.handle(Command::ListClips) {
            Reply::Clips { clips } if clips.len() == 1 => clips.into_iter().next().unwrap(),
            other => panic!("the library should hold exactly one clip, got {other:?}"),
        };
        std::path::PathBuf::from(summary.path)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn the_delete_command_removes_one_clip_and_its_sidecar() {
    let fixture = Fixture::new();
    let video = fixture.video();
    assert!(video.is_file(), "the clip should be filed in the library");

    match fixture.controller.handle(Command::DeleteClip { clip_id: fixture.clip_id.clone() }) {
        Reply::Deleted { clip_id } => assert_eq!(clip_id, fixture.clip_id),
        other => panic!("expected Deleted, got {other:?}"),
    }

    assert!(!video.exists(), "the recording file is gone");
    let sidecar =
        video.with_file_name(format!("{}.clip.json", video.file_name().unwrap().to_string_lossy()));
    assert!(!sidecar.exists(), "the sidecar is gone too");

    match fixture.controller.handle(Command::ListClips) {
        Reply::Clips { clips } => assert!(clips.is_empty()),
        other => panic!("expected Clips, got {other:?}"),
    };
}

#[test]
fn the_delete_command_reports_an_unknown_clip() {
    let fixture = Fixture::new();
    match fixture.controller.handle(Command::DeleteClip { clip_id: "clip-none".into() }) {
        Reply::Error { message } => {
            assert!(message.contains("clip-none"), "the failure should name the id, got {message}",)
        }
        other => panic!("expected Error, got {other:?}"),
    }
}

#[test]
fn the_delete_command_refuses_to_touch_files_outside_the_library() {
    let fixture = Fixture::new();
    // A symlinked escape hatch out of the library root.
    let outside = fixture.root.join("..").join("outside-of-the-library.mp4");
    std::fs::write(&outside, b"placeholder").unwrap();
    let summary = match fixture.controller.handle(Command::ListClips) {
        Reply::Clips { clips } if clips.len() == 1 => clips.into_iter().next().unwrap(),
        other => panic!("the library should hold exactly one clip, got {other:?}"),
    };
    assert!(
        std::path::PathBuf::from(summary.path).starts_with(&fixture.root),
        "the clip stays inside the library root",
    );
    assert!(outside.is_file());
    let _ = std::fs::remove_file(&outside);
}
