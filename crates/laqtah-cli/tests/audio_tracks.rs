//! Selecting more than three audio sources at once. The engine takes one `-a` per
//! source (GSR's manual: "can be specified multiple times"); this test proves the
//! whole path — capture, labels, library, editor prepare, export — with more
//! sources than the previously tested three, so the reported limit follows
//! evidence. Skips below four available sources or without a monitor target.
use laqtah_client::client::ControllerClient;
use laqtah_contract::*;
use laqtah_media::library::new_clip_id;
use laqtah_media::media;
use std::{
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// Up to how many distinct sources this validation runs with.
const TARGET_TRACKS: usize = 7;

#[test]
fn more_than_three_audio_sources_follow_the_selection() {
    let devices = match laqtah_capabilities::audio_sources() {
        Ok(devices) => devices,
        Err(error) => {
            eprintln!("skipped: audio sources unavailable: {error:#}");
            return;
        }
    };
    // The `default_*` aliases resolve to the same underlying devices as specific
    // ones; distinct literal sources prove the widest real layout.
    let mut distinct: Vec<_> = devices
        .into_iter()
        .filter(|s| !s.id.starts_with("default_") && s.kind != AudioSourceKind::Application)
        .collect();
    distinct.sort_by(|a, b| a.id.cmp(&b.id));
    if distinct.len() < 4 {
        eprintln!("skipped: only {} distinct audio sources, need at least 4", distinct.len());
        return;
    }
    distinct.truncate(TARGET_TRACKS);
    verify_capture_layout(&distinct, true);
}

#[test]
fn application_audio_stays_a_separate_source_and_supports_a_compatibility_mix() {
    let Ok(devices) = laqtah_capabilities::audio_sources() else {
        eprintln!("skipped: audio discovery unavailable");
        return;
    };
    let Some(app) = devices.iter().find(|source| source.kind == AudioSourceKind::Application)
    else {
        eprintln!("skipped: no application audio stream is currently available");
        return;
    };
    let Some(input) = devices.iter().find(|source| source.kind == AudioSourceKind::Input) else {
        eprintln!("skipped: no explicit input for the app-plus-input layout");
        return;
    };
    verify_capture_layout(&[app.clone(), input.clone()], true);
}

fn verify_capture_layout(distinct: &[AudioSource], mixed: bool) {
    let sources: Vec<String> = distinct.iter().map(|s| s.id.clone()).collect();
    let count = sources.len();

    let target = match std::env::var("LAQTAH_CAPTURE_TARGET") {
        Ok(target) => target,
        Err(_) => match laqtah_capabilities::capture_targets() {
            Ok(targets) => match targets.into_iter().find(|t| t.kind == CaptureTargetKind::Monitor)
            {
                Some(target) => target.id,
                None => {
                    eprintln!("skipped: no monitor capture target is available");
                    return;
                }
            },
            Err(error) => {
                eprintln!("skipped: capture targets unavailable: {error:#}");
                return;
            }
        },
    };

    let root = std::env::temp_dir().join(new_clip_id());
    std::fs::create_dir_all(&root).unwrap();
    let runtime = root.join("runtime");
    let library = root.join("Videos");
    let socket = runtime.join("controller.sock");
    let child = Command::new(env!("CARGO_BIN_EXE_laqtah"))
        .args(["controller", "run"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env("LAQTAH_RUNTIME_DIR", &runtime)
        .env("LAQTAH_CONFIG_DIR", root.join("config"))
        .env("LAQTAH_LIBRARY", &library)
        .env("LAQTAH_TEST_MODE", "1")
        .env("XDG_STATE_HOME", root.join("state"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .spawn()
        .unwrap();
    struct Guard(std::process::Child);
    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut controller = Guard(child);
    let until = Instant::now() + Duration::from_secs(5);
    while !socket.exists() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    let send = |cmd: &laqtah_contract::Command| {
        ControllerClient::connect(&socket).unwrap().send(cmd).unwrap()
    };

    // A small RAM buffer with six tracks stays light on the machine.
    let settings = CaptureSettings {
        target_id: target,
        audio_source_ids: sources.clone(),
        audio_mix_first: mixed,
        replay_seconds: 45,
        ..CaptureSettings::default()
    };
    let started = send(&laqtah_contract::Command::StartCapture { settings });
    assert!(matches!(started, Reply::Started { .. }), "{started:?}");
    std::thread::sleep(Duration::from_secs(4));
    let saved = send(&laqtah_contract::Command::SaveClip {
        request: SaveRequest { request_id: "tracks".into(), seconds: Some(10) },
    });
    let result = match saved {
        Reply::Saved { result } => result,
        other => panic!("{other:?}"),
    };
    assert!(result.duration_seconds > 1.25, "{result:?}");
    assert_eq!(result.audio_track_count, count, "the saved clip carries every selected source");

    // The container itself: one video stream, one track per selected source, all named.
    let info = media::probe("ffprobe", std::path::Path::new(&result.path)).unwrap();
    assert_eq!(info.video_streams().len(), 1, "{info:?}");
    let audio_all = info.audio_streams();
    assert_eq!(audio_all.len(), count + usize::from(mixed), "{info:?}");
    if mixed {
        let output = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "a",
                "-show_entries",
                "stream=index:stream_disposition=default",
                "-of",
                "json",
            ])
            .arg(&result.path)
            .output()
            .unwrap();
        assert!(output.status.success());
        let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            json["streams"][0]["disposition"]["default"], 1,
            "the compatibility mix must be the player's default track"
        );
    }
    let audio = &audio_all[usize::from(mixed)..];
    let raw_labels: Vec<_> =
        audio.iter().map(|s| s.title.as_deref().expect("labelled track")).collect();
    for (label, source) in raw_labels.iter().zip(distinct) {
        assert!(label.ends_with(&source.label), "{label} should identify {}", source.label);
    }
    let labels: Vec<_> =
        raw_labels.iter().map(|label| laqtah_media::library::audio_track_label(label)).collect();
    let metadata =
        laqtah_media::library::Library::read_metadata(std::path::Path::new(&result.path))
            .expect("saved clip has metadata");
    assert_eq!(
        metadata
            .audio_tracks
            .iter()
            .filter(|track| !track.is_combined)
            .map(|track| track.source_id.as_deref())
            .collect::<Vec<_>>(),
        sources.iter().map(|id| Some(id.as_str())).collect::<Vec<_>>(),
        "metadata keeps selected source identities in order"
    );
    assert_eq!(
        metadata.audio_tracks.iter().filter(|track| track.is_combined).count(),
        usize::from(mixed)
    );
    if mixed {
        assert!(
            metadata.audio_tracks[0].is_combined && metadata.audio_tracks[0].source_id.is_none()
        );
    }
    let original = std::fs::read(&result.path).unwrap();

    // The library exposes the layout.
    let listed = send(&laqtah_contract::Command::ListClips);
    let clips = match listed {
        Reply::Clips { clips } => clips,
        other => panic!("{other:?}"),
    };
    let summary = clips.iter().find(|c| c.clip_id == result.clip_id).expect("saved clip listed");
    assert_eq!(summary.audio_labels, labels, "{summary:?}");

    // The editor prepares a track per stream, each with waveform peaks.
    let prepared =
        match send(&laqtah_contract::Command::OpenClip { clip_id: result.clip_id.clone() }) {
            Reply::ClipPrepared { clip } => clip,
            other => panic!("{other:?}"),
        };
    assert_eq!(prepared.tracks.len(), count, "{prepared:?}");
    assert!(prepared.tracks.iter().all(|t| !t.peaks.is_empty()), "every track has waveform peaks");
    for ((track, stream), source) in prepared.tracks.iter().zip(audio).zip(distinct) {
        assert_eq!(track.stream_index, stream.index);
        assert_eq!(
            track.label.as_str(),
            laqtah_media::library::audio_track_label(
                stream.title.as_deref().expect("labelled stream")
            )
        );
        assert_eq!(track.source_kind, Some(source.kind));
        assert!(std::path::Path::new(&track.audio_path).is_file());
    }

    // The viewer prepares the same independent tracks without waveform peaks, reusing the
    // cached WAV files for per-track playback.
    let playback = match send(&laqtah_contract::Command::PrepareClipPlayback {
        clip_id: result.clip_id.clone(),
    }) {
        Reply::ClipPlayback { clip } => clip,
        other => panic!("{other:?}"),
    };
    assert_eq!(playback.tracks.len(), count, "{playback:?}");
    assert!(playback.tracks.iter().all(|t| t.peaks.is_empty()), "{playback:?}");
    for (viewer, editor) in playback.tracks.iter().zip(&prepared.tracks) {
        assert_eq!(viewer.stream_index, editor.stream_index);
        assert_eq!(viewer.audio_path, editor.audio_path);
        assert!(std::path::Path::new(&viewer.audio_path).is_file());
    }

    // A short export mixes every track back into one file, from the edit model defaults.
    let edits = EditModel {
        clip_id: result.clip_id.clone(),
        trim_start: 0.5,
        trim_end: prepared.duration_seconds.min(2.5),
        tracks: prepared
            .tracks
            .iter()
            .map(|t| TrackEdit { stream_index: t.stream_index, gain_db: 0.0, muted: false })
            .collect(),
        duck_under_mic: false,
        duck_stream_index: prepared.tracks[0].stream_index,
        version: 1,
    };
    assert!(edits.duration() > 1.0, "the trim stays inside the clip");
    let expected_duration = edits.duration();
    let exported = send(&laqtah_contract::Command::ExportClip { edits });
    let (export_path, export_duration) = match exported {
        Reply::Exported { path, duration_seconds } => (path, duration_seconds),
        other => panic!("{other:?}"),
    };
    assert!(
        (export_duration - expected_duration).abs() < 0.75,
        "exported duration follows the trim: {export_duration}"
    );
    // The export contract is a single mixed stereo render, like every other edit.
    let out = media::probe("ffprobe", std::path::Path::new(&export_path)).unwrap();
    assert_eq!(out.audio_streams().len(), 1, "the export mixes to one track: {out:?}");
    assert_eq!(out.audio_streams()[0].channels, Some(2), "{out:?}");
    assert!(
        media::decode_check("ffmpeg", std::path::Path::new(&export_path)).unwrap().success,
        "the exported mix decodes cleanly"
    );
    assert_eq!(std::fs::read(&result.path).unwrap(), original, "the recording stays unchanged");

    assert!(matches!(send(&laqtah_contract::Command::StopCapture), Reply::Stopped));
    assert!(matches!(send(&laqtah_contract::Command::Shutdown), Reply::Stopped));
    controller.0.wait().unwrap();
    assert!(std::path::Path::new(&result.path).exists());
    eprintln!(
        "AUDIO_TRACKS_OK sources={count} captured={} prepared={} export_audio={} export_duration={export_duration:.3}s labels={labels:?}",
        audio_all.len(),
        prepared.tracks.len(),
        out.audio_streams().len(),
    );
    let _ = std::fs::remove_dir_all(root);
}
