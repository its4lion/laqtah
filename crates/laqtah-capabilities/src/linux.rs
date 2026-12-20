//! Discovery of what the capture engine can do on this machine.
//!
//! Sources are discovered generically: whatever the engine lists is offered, and the audio
//! kind is derived from the audio server so a microphone is never presented as a playback
//! device and the other way round. Application audio is also read from the audio server's
//! sink-inputs, because the engine can omit an application that the server is already playing.

use super::{QUALITIES, REPLAY_OPTIONS, VIDEO_BITRATE_PRESETS_KBPS};
use anyhow::{Context, Result};
use laqtah_contract::{
    AudioSource, AudioSourceKind, CONTRACT_VERSION, Capabilities, CaptureTarget, CaptureTargetKind,
    VideoCodec,
};
use laqtah_session::{GSR_BIN, list_audio_devices};
use serde_json::Value;
use std::process::Command;

/// `pactl` gained `-f json` in PulseAudio 16. Older clients only print the text listing.
const PACTL_JSON_MAJOR: u32 = 16;

/// Reads the engine version.
pub fn engine_version() -> Result<String> {
    let output = laqtah_media::process::bounded_output(Command::new(GSR_BIN).arg("--version"))
        .with_context(|| format!("failed to run {GSR_BIN} --version"))?;
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Lists the capture targets of the engine.
pub fn capture_targets() -> Result<Vec<CaptureTarget>> {
    let output =
        laqtah_media::process::bounded_output(Command::new(GSR_BIN).arg("--list-capture-options"))
            .with_context(|| format!("failed to run {GSR_BIN} --list-capture-options"))?;

    let mut targets = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (id, native): (String, Option<String>) = match line.split_once('|') {
            Some((id, native)) => (id.to_string(), Some(native.trim().to_string())),
            None => (line.to_string(), None),
        };

        let (width, height): (Option<u32>, Option<u32>) =
            match native.as_deref().and_then(|value| value.split_once('x')) {
                Some((width, height)) => (width.parse().ok(), height.parse().ok()),
                None => (None, None),
            };

        // The desktop portal is the window picker: show it as "Window" and keep the raw id.
        // "region" is not a selectable target in Laqtah.
        if id == "region" {
            continue;
        }
        let kind = if id == "portal" {
            CaptureTargetKind::Portal
        } else if id == "window" {
            CaptureTargetKind::Window
        } else {
            CaptureTargetKind::Monitor
        };
        let label = if kind == CaptureTargetKind::Portal {
            "Window".to_string()
        } else {
            match &width {
                Some(width) => format!("{id} ({width}x{})", height.unwrap_or(0)),
                None => id.clone(),
            }
        };

        targets.push(CaptureTarget { label, id, kind, native_width: width, native_height: height });
    }
    Ok(targets)
}

/// The names the audio server knows as playback devices.
fn playback_device_names() -> Vec<String> {
    pactl_names("short", "sinks")
}

/// The names the audio server knows as capture devices.
fn capture_device_names() -> Vec<String> {
    pactl_names("short", "sources")
}

/// Reads the device names of the audio server.
fn pactl_names(list: &str, kind: &str) -> Vec<String> {
    let Ok(output) =
        laqtah_media::process::bounded_output(Command::new("pactl").args(["list", list, kind]))
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        // The short listing is `index name server format state`, the name is the second field.
        .filter_map(|line| line.split_whitespace().nth(1))
        .map(ToString::to_string)
        .collect()
}

/// Lists the audio sources of the engine, with their kind.
pub fn audio_sources() -> Result<Vec<AudioSource>> {
    Ok(audio_sources_with_warning()?.0)
}

fn audio_sources_with_warning() -> Result<(Vec<AudioSource>, Option<String>)> {
    let devices = list_audio_devices()?;
    let sources = capture_device_names();
    let sinks = playback_device_names();

    let mut result: Vec<_> = devices
        .into_iter()
        .map(|device| {
            let kind = classify_audio_source(&device.id, &sources, &sinks);
            AudioSource { label: device.label, id: device.id, kind }
        })
        .collect();

    let (engine_apps, engine_error) = match laqtah_session::list_audio_applications() {
        Ok(apps) => (apps, false),
        Err(_) => (Vec::new(), true),
    };
    let sink_input_apps = pactl_application_names();
    let warning = application_warning(engine_error, &engine_apps, &sink_input_apps);
    result.extend(merge_application_sources(&engine_apps, &sink_input_apps));
    Ok((result, warning))
}

/// Explains a discovery gap without claiming that an unlisted application is capturable.
fn application_warning(
    engine_error: bool,
    engine_names: &[String],
    sink_input_names: &[String],
) -> Option<String> {
    if engine_error && sink_input_names.is_empty() {
        Some("Application audio is unavailable. Device sources are still usable; run diagnostics for details.".into())
    } else if engine_error {
        Some("Application audio discovery from the capture engine is unavailable; applications were read from the audio server and may not be capturable. Device sources are still usable; run diagnostics for details.".into())
    } else if sink_input_names
        .iter()
        .any(|name| !engine_names.iter().any(|engine| engine.eq_ignore_ascii_case(name)))
    {
        Some("Some applications are visible to the audio server but not listed by the capture engine; they may not be capturable until the application starts playing audio. Run diagnostics for details.".into())
    } else {
        None
    }
}

/// Reads the application names of the audio server's sink-inputs.
///
/// A sink-input is a playback stream, not a device, so monitor sources and output devices are
/// never offered as applications. A missing `pactl` is silent: the engine's own listing remains
/// the only application source in that case.
fn pactl_application_names() -> Vec<String> {
    if pactl_supports_json()
        && let Ok(output) = laqtah_media::process::bounded_output(Command::new("pactl").args([
            "-f",
            "json",
            "list",
            "sink-inputs",
        ]))
        && output.status.success()
        && let Some(names) = parse_sink_inputs_json(&String::from_utf8_lossy(&output.stdout))
    {
        return names;
    }

    let Ok(output) =
        laqtah_media::process::bounded_output(Command::new("pactl").args(["list", "sink-inputs"]))
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    parse_sink_inputs_text(&String::from_utf8_lossy(&output.stdout))
}

/// Whether the installed `pactl` understands `-f json`.
fn pactl_supports_json() -> bool {
    let Ok(output) = laqtah_media::process::bounded_output(Command::new("pactl").arg("--version"))
    else {
        return false;
    };
    pactl_version_supports_json(&String::from_utf8_lossy(&output.stdout))
}

fn pactl_version_supports_json(version: &str) -> bool {
    version
        .split_whitespace()
        .nth(1)
        .and_then(|version| version.split(['.', '-']).next())
        .and_then(|major| major.parse::<u32>().ok())
        .is_some_and(|major| major >= PACTL_JSON_MAJOR)
}

/// Parses `pactl -f json list sink-inputs`.
fn parse_sink_inputs_json(text: &str) -> Option<Vec<String>> {
    let inputs: Vec<Value> = serde_json::from_str(text).ok()?;
    Some(inputs.iter().filter_map(application_from_json).collect())
}

fn application_from_json(input: &Value) -> Option<String> {
    let properties = input.get("properties")?.as_object()?;
    let property = |key: &str| {
        properties.get(key).and_then(Value::as_str).map(str::trim).filter(|value| !value.is_empty())
    };
    let application =
        property("application.name").or_else(|| property("application.process.binary"));
    let has_client = input.get("client").is_some_and(|client| !client.is_null());
    let name = application.or_else(|| has_client.then(|| property("media.name")).flatten())?;
    clean_application_name(name)
}

/// Parses the text form of `pactl list sink-inputs`.
///
/// Each `Sink Input #` block is one playback stream. Streams without a client are virtual
/// loopbacks, not applications, and are skipped even when they have a `media.name`.
fn parse_sink_inputs_text(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut current: Option<SinkInputProperties> = None;

    for line in text.lines() {
        if line.starts_with("Sink Input #") {
            if let Some(name) = current.take().and_then(|input| input.name()) {
                names.push(name);
            }
            current = Some(SinkInputProperties::default());
            continue;
        }

        let Some(input) = current.as_mut() else {
            continue;
        };
        let line = line.trim();
        if let Some(client) = line.strip_prefix("Client:") {
            let client = client.trim();
            input.has_client = !client.is_empty() && !client.eq_ignore_ascii_case("n/a");
            continue;
        }
        let Some((key, value)) = line.split_once(" = ") else {
            continue;
        };
        match key {
            "application.name" => input.application = Some(unquote_property(value)),
            "application.process.binary" => input.binary = Some(unquote_property(value)),
            "media.name" => input.media = Some(unquote_property(value)),
            _ => {}
        }
    }

    if let Some(name) = current.and_then(|input| input.name()) {
        names.push(name);
    }
    names
}

#[derive(Default)]
struct SinkInputProperties {
    application: Option<String>,
    binary: Option<String>,
    media: Option<String>,
    has_client: bool,
}

impl SinkInputProperties {
    /// The application name, then its binary, then the stream name for a real client stream.
    fn name(&self) -> Option<String> {
        let name = self
            .application
            .as_deref()
            .or(self.binary.as_deref())
            .or_else(|| self.has_client.then_some(self.media.as_deref()).flatten())?;
        clean_application_name(name)
    }
}

/// Removes the quotes and backslash escapes of a `pactl` property value.
fn unquote_property(value: &str) -> String {
    let value = value.trim();
    let value = value.strip_prefix('"').and_then(|value| value.strip_suffix('"')).unwrap_or(value);
    let mut result = String::with_capacity(value.len());
    let mut escaped = false;
    for character in value.chars() {
        if escaped {
            result.push(character);
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else {
            result.push(character);
        }
    }
    if escaped {
        result.push('\\');
    }
    result
}

/// An application name is usable only when it is non-empty and not GSR's mix/terminator syntax.
fn clean_application_name(name: &str) -> Option<String> {
    let name = name.trim();
    (!name.is_empty() && !name.contains(['|', '\0'])).then(|| name.to_string())
}

/// Merges engine and sink-input applications, preferring the audio server's label.
///
/// Matching is case-insensitive because GSR's `app:` selectors are. Duplicate streams of the
/// same application collapse to one source, and the id uses the label that survives.
fn merge_application_sources(
    engine_names: &[String],
    sink_input_names: &[String],
) -> Vec<AudioSource> {
    let mut candidates: Vec<(bool, String)> = sink_input_names
        .iter()
        .map(|name| (true, name.clone()))
        .chain(engine_names.iter().map(|name| (false, name.clone())))
        .collect();
    // The audio server wins a case-insensitive tie, then the casing itself breaks the tie so the
    // label and id stay the same even when the stream order changes.
    candidates.sort_by(|(left_stream, left), (right_stream, right)| {
        left.to_lowercase()
            .cmp(&right.to_lowercase())
            .then_with(|| right_stream.cmp(left_stream))
            .then_with(|| left.cmp(right))
    });

    let mut sources: Vec<AudioSource> = Vec::new();
    for (_, name) in candidates {
        let Some(name) = clean_application_name(&name) else {
            continue;
        };
        if sources.iter().any(|source| source.label.eq_ignore_ascii_case(&name)) {
            continue;
        }
        sources.push(AudioSource {
            id: format!("app:{name}"),
            label: name,
            kind: AudioSourceKind::Application,
        });
    }
    sources
}

/// Works out what kind of source an id refers to.
///
/// The engine lists the same names the audio server uses, so a monitor is a playback device
/// that is captured through its loopback, and everything else that is a capture device is a
/// microphone.
fn classify_audio_source(
    id: &str,
    capture_devices: &[String],
    playback_devices: &[String],
) -> AudioSourceKind {
    match id {
        "default_output" => return AudioSourceKind::DefaultOutput,
        "default_input" => return AudioSourceKind::DefaultInput,
        _ => {}
    }
    if id.ends_with(".monitor") {
        return AudioSourceKind::OutputMonitor;
    }
    let is_capture_device = capture_devices.iter().any(|name| name == id);
    let is_playback_device = playback_devices.iter().any(|name| name == id);
    match (is_capture_device, is_playback_device) {
        (true, true) => {
            // The device is both, so it is not clear which side would be captured.
            AudioSourceKind::Unknown
        }
        (true, false) => AudioSourceKind::Input,
        (false, true) => AudioSourceKind::Output,
        (false, false) => AudioSourceKind::Unknown,
    }
}

/// The codecs the pinned engine advertises, in its own order.
///
/// GSR lists `h264`, `h264_software`, `hevc`, `av1` and their Vulkan/10-bit variants when the
/// GPU supports them; VP8/VP9 appear only if the build can actually encode them. An unreadable
/// or older report falls back to offering every codec, and the engine still validates at start.
fn supported_codecs() -> Vec<VideoCodec> {
    // Codec support is fixed for the process lifetime and capabilities are re-requested on every
    // audio-server event, so the engine is asked once instead of on every refresh.
    static CODECS: std::sync::OnceLock<Vec<VideoCodec>> = std::sync::OnceLock::new();
    CODECS
        .get_or_init(|| {
            let Ok(output) =
                laqtah_media::process::bounded_output(Command::new(GSR_BIN).arg("--info"))
            else {
                return VideoCodec::ALL.to_vec();
            };
            if !output.status.success() {
                return VideoCodec::ALL.to_vec();
            }
            let found = codecs_from_info(&String::from_utf8_lossy(&output.stdout));
            if found.is_empty() { VideoCodec::ALL.to_vec() } else { found }
        })
        .clone()
}

fn codecs_from_info(text: &str) -> Vec<VideoCodec> {
    let mut section = false;
    let mut found = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix("section=") {
            section = name == "video_codecs";
            continue;
        }
        if !section || line.is_empty() {
            continue;
        }
        let codec = if line == "h264" || line.starts_with("h264_") {
            Some(VideoCodec::H264)
        } else if line == "hevc" || line.starts_with("hevc_") {
            Some(VideoCodec::Hevc)
        } else if line == "av1" || line.starts_with("av1_") {
            Some(VideoCodec::Av1)
        } else if line == "vp8" {
            Some(VideoCodec::Vp8)
        } else if line == "vp9" {
            Some(VideoCodec::Vp9)
        } else {
            None
        };
        if let Some(codec) = codec
            && !found.contains(&codec)
        {
            found.push(codec);
        }
    }
    found
}

/// Whether the installed engine can keep its replay ring on disk.
///
/// The flag is part of GSR's command line; a build without it only has the RAM ring. The
/// answer is fixed for the process lifetime, so help is read once.
pub fn disk_replay_supported() -> bool {
    static SUPPORTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        for flag in ["--help", "--info"] {
            let Ok(output) = laqtah_media::process::bounded_output(Command::new(GSR_BIN).arg(flag))
            else {
                continue;
            };
            let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&output.stderr));
            if advertises_replay_storage(&text) {
                return true;
            }
        }
        false
    })
}

fn advertises_replay_storage(text: &str) -> bool {
    text.contains("-replay-storage")
}

/// Builds the capability report.
pub fn capabilities() -> Result<Capabilities> {
    let (audio_sources, audio_source_warning) = audio_sources_with_warning()?;
    Ok(Capabilities {
        contract_version: CONTRACT_VERSION,
        engine: GSR_BIN.to_string(),
        engine_version: engine_version().unwrap_or_else(|_| "unknown".to_string()),
        capture_targets: capture_targets()?,
        audio_sources,
        // GSR documents repeated `-a`, not a numeric ceiling. Resource validation remains.
        max_audio_tracks: None,
        tested_audio_tracks: 7,
        audio_source_warning,
        qualities: QUALITIES.to_vec(),
        video_codecs: supported_codecs(),
        video_bitrate_options: VIDEO_BITRATE_PRESETS_KBPS.to_vec(),
        replay_seconds_options: REPLAY_OPTIONS.to_vec(),
        supports_replay: true,
        // GSR's ordinary recording mode (`-r` omitted) is always available; the engine
        // supervises it over the same private IPC socket.
        supports_session_recording: true,
        // The controller fills RAM/disk figures for the library root; discovery stays pure.
        memory: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Captured from `gpu-screen-recorder --info` on the NVIDIA validation machine.
    const GSR_INFO: &str = "section=system_info\ndisplay_server|wayland\nsection=video_codecs\nh264\nh264_software\nhevc\nav1\nsection=image_formats\njpeg\npng\n";

    #[test]
    fn info_parsing_keeps_only_advertised_codecs_in_engine_order() {
        assert_eq!(
            codecs_from_info(GSR_INFO),
            vec![VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1]
        );
        assert!(codecs_from_info("section=video_codecs\nh264\nvp9\n").contains(&VideoCodec::Vp9));
        assert!(codecs_from_info("section=image_formats\njpeg\n").is_empty());
    }

    // Captured with `pactl list sink-inputs`: Discord twice, Zen twice with different casing,
    // and a virtual Crossfade loopback that must not become an application.
    const SINK_INPUTS_TEXT: &str = r#"
Sink Input #5445
    Driver: PipeWire
    Client: 318
    Properties:
        application.name = "WEBRTC VoiceEngine"
        application.process.binary = "Discord"
        media.name = "playStream"

Sink Input #5446
    Driver: PipeWire
    Client: 319
    Properties:
        application.name = "WEBRTC VoiceEngine"
        application.process.binary = "Discord"
        media.name = "playStream"

Sink Input #7828
    Driver: PipeWire
    Client: 1707
    Properties:
        application.name = "Zen"
        application.process.binary = "zen-bin"
        media.name = "YouTube"

Sink Input #7829
    Driver: PipeWire
    Client: 1708
    Properties:
        application.name = "zen"
        application.process.binary = "zen-bin"
        media.name = "YouTube"

Sink Input #125
    Driver: PipeWire
    Client: n/a
    Properties:
        media.name = "Crossfade ch2 stream out"
        node.virtual = "true"
"#;

    const SINK_INPUTS_JSON: &str = r#"[
        {"index": 5445, "client": 318, "properties": {
            "application.name": "WEBRTC VoiceEngine",
            "application.process.binary": "Discord",
            "media.name": "playStream"
        }},
        {"index": 7828, "client": 1707, "properties": {
            "application.name": "Zen",
            "application.process.binary": "zen-bin",
            "media.name": "YouTube"
        }},
        {"index": 125, "client": null, "properties": {
            "media.name": "Crossfade ch2 stream out",
            "node.virtual": "true"
        }},
        {"index": 9000, "client": 9001, "properties": {
            "application.process.binary": "some-player",
            "media.name": "A track"
        }}
    ]"#;

    #[test]
    fn sink_inputs_are_merged_with_engine_apps_without_duplicates() {
        let sink_inputs = parse_sink_inputs_text(SINK_INPUTS_TEXT);
        assert_eq!(sink_inputs, ["WEBRTC VoiceEngine", "WEBRTC VoiceEngine", "Zen", "zen"]);

        let engine = ["webrtc voiceengine".to_string(), "Some Game".to_string()];
        let sources = merge_application_sources(&engine, &sink_inputs);

        assert_eq!(
            sources.iter().map(|source| source.id.as_str()).collect::<Vec<_>>(),
            ["app:Some Game", "app:WEBRTC VoiceEngine", "app:Zen"]
        );
        assert_eq!(
            sources.iter().map(|source| source.label.as_str()).collect::<Vec<_>>(),
            ["Some Game", "WEBRTC VoiceEngine", "Zen"]
        );
        assert!(sources.iter().all(|source| source.kind == AudioSourceKind::Application));
        assert!(sources.iter().all(|source| !source.label.to_lowercase().contains("crossfade")));
    }

    #[test]
    fn json_sink_inputs_skip_virtual_streams_and_use_binary_fallback() {
        let sink_inputs = parse_sink_inputs_json(SINK_INPUTS_JSON).unwrap();
        assert_eq!(sink_inputs, ["WEBRTC VoiceEngine", "Zen", "some-player"]);

        let sources = merge_application_sources(&[], &sink_inputs);
        assert_eq!(
            sources.iter().map(|source| source.id.as_str()).collect::<Vec<_>>(),
            ["app:some-player", "app:WEBRTC VoiceEngine", "app:Zen"]
        );
    }

    #[test]
    fn text_sink_inputs_prefer_application_name_and_ignore_loopbacks() {
        let text = r#"
Sink Input #1
    Client: 10
    Properties:
        application.name = "Zen"
        application.process.binary = "zen-bin"
        media.name = "YouTube"

Sink Input #2
    Client: 11
    Properties:
        application.process.binary = "some-player"
        media.name = "A track"

Sink Input #3
    Client: 12
    Properties:
        media.name = "Only a stream name"

Sink Input #4
    Client: n/a
    Properties:
        media.name = "Loopback with no application"
"#;
        assert_eq!(parse_sink_inputs_text(text), ["Zen", "some-player", "Only a stream name"]);
    }

    #[test]
    fn pactl_version_selects_json_only_when_supported() {
        assert!(pactl_version_supports_json("pactl 17.0-134-g77d25\n"));
        assert!(pactl_version_supports_json("pactl 16.1\n"));
        assert!(!pactl_version_supports_json("pactl 15.99.1\n"));
        assert!(!pactl_version_supports_json("not a version"));
    }

    #[test]
    fn casing_does_not_change_the_application_id() {
        let engine = ["ZEN".to_string()];
        let first = merge_application_sources(&engine, &["Zen".to_string(), "zen".to_string()]);
        let second = merge_application_sources(&engine, &["zen".to_string(), "Zen".to_string()]);
        assert_eq!(first[0].id, "app:Zen");
        assert_eq!(first[0].label, "Zen");
        assert_eq!(first[0].id, second[0].id);
        assert_eq!(first[0].label, second[0].label);
    }

    #[test]
    fn warnings_distinguish_a_missing_engine_from_unlisted_apps() {
        let engine = ["WEBRTC VoiceEngine".to_string()];
        assert_eq!(application_warning(false, &engine, &engine), None);

        let sink_inputs = ["WEBRTC VoiceEngine".to_string(), "Zen".to_string()];
        let warning = application_warning(false, &engine, &sink_inputs).unwrap();
        assert!(warning.contains("not listed by the capture engine"));

        let warning = application_warning(true, &[], &sink_inputs).unwrap();
        assert!(warning.contains("may not be capturable"));

        let warning = application_warning(true, &[], &[]).unwrap();
        assert!(warning.contains("Application audio is unavailable"));
    }

    #[test]
    fn disk_replay_support_is_read_from_the_engine_help_text() {
        assert!(advertises_replay_storage("-replay-storage <ram|disk>"));
        assert!(!advertises_replay_storage("gpu-screen-recorder 5.2.4\n"));
    }

    #[test]
    fn malformed_json_is_reported_as_a_parse_failure() {
        assert!(parse_sink_inputs_json("not json").is_none());
    }
}
