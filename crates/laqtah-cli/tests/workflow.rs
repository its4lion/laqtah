//! Silent, short real-FFmpeg integration tests. No screen or microphone capture.
use laqtah_contract::TrackEdit;
use laqtah_media::editor;
use laqtah_media::edits;
use laqtah_media::library::{Library, new_clip_id};
use laqtah_media::pcm::Pcm;
use laqtah_media::playback;
use std::{
    path::PathBuf,
    process::Command,
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};
struct Fixture {
    root: PathBuf,
    video: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(new_clip_id());
        std::fs::create_dir_all(&root).unwrap();
        let video = root.join("Original with spaces.mp4");
        let out = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=320x180:r=30:d=4",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=4",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=880:sample_rate=48000:duration=4",
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-map",
                "2:a",
                "-c:v",
                "libx264",
                "-threads",
                "2",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-metadata:s:a:0",
                "title=Game",
                "-metadata:s:a:1",
                "title=Voice",
                "-t",
                "4",
                "-n",
            ])
            .arg(&video)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        Self { root, video }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// A montage of two identically shaped clips lasts the sum of both.
#[test]
fn a_montage_stitches_same_shape_clips_end_to_end() {
    let f = Fixture::new();
    let second = f.root.join("second.mp4");
    std::fs::copy(&f.video, &second).unwrap();
    let dest = f.root.join("Gaming").join("montage-out.mp4");
    let seconds = laqtah_media::editor::montage(
        "ffmpeg",
        &[f.video.clone(), second.clone()],
        &dest,
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        |_| {},
    )
    .unwrap();
    assert!((seconds - 8.0).abs() < 1.0, "4s + 4s of clips, got {seconds:.2}s");
    let probed = laqtah_media::media::probe("ffprobe", &dest).unwrap();
    assert_eq!(probed.video_streams().len(), 1);
    // The tracks keep their order per input pair.
    assert_eq!(probed.audio_streams().len(), 2);
    // The originals are untouched.
    assert!(f.video.exists());
    assert!(second.exists());
}

/// A montage is refused when the clips differ in shape, and the input stays whole.
#[test]
fn a_montage_refuses_different_shapes() {
    let f = Fixture::new();
    // Re-encode one copy at another size to break the advice.
    let other = f.root.join("other.mp4");
    let out = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=640x360:r=30:d=1",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&other)
        .output()
        .unwrap();
    assert!(out.status.success());
    let dest = f.root.join("montage-bad.mp4");
    let result = laqtah_media::editor::montage(
        "ffmpeg",
        &[f.video.clone(), other.clone()],
        &dest,
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        |_| {},
    );
    assert!(result.is_err(), "a mismatched montage must fail");
    assert!(!dest.exists(), "nothing at the destination was produced");
    assert!(f.video.exists());
    assert!(other.exists());
}

/// The ducking preset exports a clean, single-track file like every other edit.
#[test]
fn the_ducking_preset_exports_one_track_that_matches_the_trim() {
    let f = Fixture::new();
    let clip = editor::prepare(&f.video, &new_clip_id(), &[]).unwrap();
    let mut model = edits::initial(&clip);
    model.trim_start = 1.0;
    model.trim_end = 3.0;
    model.duck_under_mic = true;
    // In the fixture the second track stands in for the microphone; the first is the key.
    let key = clip.tracks.first().map(|track| track.stream_index).unwrap_or(0);
    let mic = clip.tracks.last().map(|track| track.stream_index).unwrap_or(0);
    model.duck_stream_index = mic;
    let _ = key;
    let dest = f.root.join("ducked.mp4");
    let seconds = editor::export("ffmpeg", &f.video, &model, &dest).unwrap();
    assert!((seconds - 2.0).abs() < 0.4, "the trim kept {seconds:.2}s");
    let probed = laqtah_media::media::probe("ffprobe", &dest).unwrap();
    assert_eq!(probed.video_streams().len(), 1);
    assert_eq!(probed.audio_streams().len(), 1, "the composition has one track");
    assert!(f.video.exists(), "the original is untouched");
}

fn rms(path: &std::path::Path) -> f64 {
    let mut pcm = Pcm::open(path).unwrap();
    let values = pcm.read(4800, 24000).unwrap();
    (values.iter().map(|p| f64::from(p[0]).powi(2)).sum::<f64>() / values.len() as f64).sqrt()
}

#[test]
fn a_compatibility_mix_is_not_edited_or_exported_twice() {
    let f = Fixture::new();
    let recording = f.root.join("with-mix.mp4");
    let output = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-n", "-i"])
        .arg(&f.video)
        .args([
            "-filter_complex",
            "[0:a:0][0:a:1]amix=inputs=2:normalize=0[mix]",
            "-map",
            "0:v",
            "-map",
            "[mix]",
            "-map",
            "0:a:0",
            "-map",
            "0:a:1",
            "-c:v",
            "copy",
            "-c:a",
            "aac",
        ])
        .arg(&recording)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let info = laqtah_media::media::probe("ffprobe", &recording).unwrap();
    let mut metadata = laqtah_media::library::metadata_for(&new_clip_id(), &info, &[], None);
    metadata.audio_tracks[0].is_combined = true;
    Library::new(&f.root).write_metadata(&recording, &metadata).unwrap();
    let original = std::fs::read(&recording).unwrap();
    let clip = editor::prepare(&recording, &metadata.clip_id, &[]).unwrap();
    assert_eq!(clip.tracks.iter().map(|track| track.stream_index).collect::<Vec<_>>(), [2, 3]);
    let mut model = edits::initial(&clip);
    model.trim_start = 0.5;
    model.trim_end = 2.5;
    model.tracks[0].gain_db = -6.0;
    model.tracks[1].muted = true;
    let export = f.root.join("mixed-export.mp4");
    editor::export("ffmpeg", &recording, &model, &export).unwrap();
    let wav = f.root.join("export.wav");
    editor::extract_track("ffmpeg", &export, 1, &wav).unwrap();
    let ratio = rms(&wav) / rms(std::path::Path::new(&clip.tracks[0].audio_path));
    assert!(
        (ratio - 10f64.powf(-6.0 / 20.0)).abs() < 0.04,
        "Compatibility mix leaked into export: {ratio}"
    );
    model.tracks.push(TrackEdit { stream_index: 1, gain_db: 0.0, muted: false });
    assert!(editor::export("ffmpeg", &recording, &model, &f.root.join("bad.mp4")).is_err());
    assert_eq!(std::fs::read(&recording).unwrap(), original);
    let montage = f.root.join("montage-with-mix.mp4");
    editor::montage(
        "ffmpeg",
        &[recording.clone(), recording.clone()],
        &montage,
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .unwrap();
    assert_eq!(editor::prepare(&montage, &new_clip_id(), &[]).unwrap().tracks.len(), 2);
}

#[test]
fn real_native_prepare_seek_mix_and_export_preserve_the_original() {
    let f = Fixture::new();
    let original = std::fs::read(&f.video).unwrap();
    let clip_id = new_clip_id();
    let viewer = editor::prepare_playback(&f.video, &clip_id, &AtomicBool::new(false)).unwrap();
    assert_eq!(viewer.tracks.len(), 2);
    for track in &viewer.tracks {
        assert!(track.peaks.is_empty());
        let wav = std::path::Path::new(&track.audio_path);
        assert!(wav.is_file());
        assert!(!wav.with_extension("peaks.json").exists());
    }
    let clip = editor::prepare(&f.video, &clip_id, &[]).unwrap();
    assert_eq!(clip.tracks.len(), 2);
    for (viewer_track, editor_track) in viewer.tracks.iter().zip(&clip.tracks) {
        assert_eq!(viewer_track.audio_path, editor_track.audio_path);
        assert!(!editor_track.peaks.is_empty());
    }
    assert!(!clip.tracks[0].peaks.is_empty());
    let frame = playback::decode_frame("ffmpeg", &f.video, 1.0).unwrap();
    assert_eq!(frame.rgba.len(), 320 * 180 * 4);
    let mut summary = Library::new(f.root.clone()).describe(&f.video);
    summary.clip_id = clip_id;
    let preview = laqtah_ui::preview::Preview::open_viewer(summary);
    let until = Instant::now() + Duration::from_secs(3);
    while preview.pixels().size().0 == 0 && preview.error().is_none() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(preview.pixels().size(), (320, 180), "{:?}", preview.error());
    assert!(!preview.playing());
    preview.seek(1.0);
    let until = Instant::now() + Duration::from_secs(3);
    while preview.position() != 1.0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(preview.position(), 1.0, "{:?}", preview.error());
    drop(preview);
    let mut model = edits::initial(&clip);
    model.trim_start = 0.5;
    model.trim_end = 2.5;
    model.tracks[0].gain_db = -6.0;
    model.tracks[1].muted = true;
    let export = f.root.join("Export.mp4");
    let duration = editor::export("ffmpeg", &f.video, &model, &export).unwrap();
    assert!((duration - 2.0).abs() < 0.15);
    let out_wav = f.root.join("mix.wav");
    editor::extract_track("ffmpeg", &export, 1, &out_wav).unwrap();
    let ratio = rms(&out_wav) / rms(std::path::Path::new(&clip.tracks[0].audio_path));
    assert!((ratio - 10f64.powf(-6.0 / 20.0)).abs() < 0.04, "Gain ratio: {ratio}");
    assert_eq!(std::fs::read(&f.video).unwrap(), original);
    assert!(
        editor::export("ffmpeg", &f.video, &model, &export).is_err(),
        "Existing export must not be replaced"
    );
}
#[test]
fn muted_export_is_silent_and_cancel_keeps_originals() {
    let f = Fixture::new();
    let original = std::fs::read(&f.video).unwrap();
    let clip = editor::prepare(&f.video, &new_clip_id(), &[]).unwrap();
    let mut model = edits::initial(&clip);
    model.trim_end = 1.0;
    for t in &mut model.tracks {
        t.muted = true;
    }
    let export = f.root.join("Silent.mp4");
    editor::export("ffmpeg", &f.video, &model, &export).unwrap();
    let wav = f.root.join("silent.wav");
    editor::extract_track("ffmpeg", &export, 1, &wav).unwrap();
    assert!(rms(&wav) < 0.0001);
    let cancelled = f.root.join("Cancelled.mp4");
    assert!(
        editor::export_cancellable(
            "ffmpeg",
            &f.video,
            &model,
            &cancelled,
            Arc::new(AtomicBool::new(true)),
            |_| {}
        )
        .is_err()
    );
    assert!(!cancelled.exists());
    assert_eq!(std::fs::read(&f.video).unwrap(), original);
}
#[test]
fn malformed_edits_and_outside_library_paths_are_rejected() {
    let f = Fixture::new();
    let info = laqtah_media::media::probe("ffprobe", &f.video).unwrap();
    let streams = info.audio_streams().iter().map(|s| s.index).collect::<Vec<_>>();
    let mut model = laqtah_contract::EditModel {
        clip_id: "test".into(),
        trim_start: f64::NAN,
        trim_end: 1.0,
        tracks: streams
            .iter()
            .map(|i| TrackEdit { stream_index: *i, gain_db: 0.0, muted: false })
            .collect(),
        duck_under_mic: false,
        duck_stream_index: 0,
        version: 1,
    };
    assert!(edits::validate(&model, 4.0, &streams).is_err());
    model.trim_start = 0.0;
    model.tracks[0].gain_db = f64::INFINITY;
    assert!(edits::validate(&model, 4.0, &streams).is_err());
    let root = f.root.join("Library");
    std::fs::create_dir(&root).unwrap();
    assert!(laqtah_storage::storage::contained(&root, &f.video).is_err());
    let lib = Library::new(root);
    assert!(lib.find("../../outside").is_err());
}

/// A source that starts later must keep its silence at the start of the extracted track.
#[test]
fn a_delayed_audio_source_keeps_its_offset_in_the_extracted_track() {
    let root = std::env::temp_dir().join(new_clip_id());
    std::fs::create_dir_all(&root).unwrap();
    let video = root.join("offset.mp4");
    let output = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=160x90:r=25:d=3",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=2",
            "-filter_complex",
            "[1:a]adelay=500|500[late]",
            "-map",
            "0:v",
            "-map",
            "[late]",
            "-c:v",
            "libx264",
            "-threads",
            "2",
            "-preset",
            "ultrafast",
            "-c:a",
            "aac",
            "-t",
            "3",
            "-n",
        ])
        .arg(&video)
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));

    let wav = root.join("late.wav");
    editor::extract_track("ffmpeg", &video, 1, &wav).unwrap();
    let mut pcm = Pcm::open(&wav).unwrap();
    let lead = pcm.read(0, 12_000).unwrap();
    let quiet = lead.iter().all(|frame| frame[0].abs() < 0.01);
    let signal = pcm.read(36_000, 12_000).unwrap();
    let loud = signal.iter().any(|frame| frame[0].abs() > 0.05);
    assert!(quiet, "the leading silence of the delayed source was lost");
    assert!(loud, "the delayed source produced no signal");
    let _ = std::fs::remove_dir_all(root);
}
