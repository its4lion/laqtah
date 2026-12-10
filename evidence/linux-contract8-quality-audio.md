# Linux contract-8 validation — quality, audio, save and export

Deliberate end-to-end pass after the Medal-style quality work and the event-driven audio list.
The installed binary had been stale (contract 7), so it was rebuilt and reinstalled before the
run. No source change was needed for the capture itself.

**Verdict: pass for the exercised paths.** One honest limitation found: GSR 6.2.1 on this NVIDIA
GPU cannot encode VP8/VP9 at all (`--info` lists no VP8/VP9, and `-encoder cpu` accepts only
H.264), so those two codecs are selectable but rejected with a clear error instead of silently
falling back.

## Environment

| Item | Value |
| --- | --- |
| OS | CachyOS (rolling), kernel 7.3.7-2-cachyos |
| Session | Wayland, KDE Plasma |
| GPU | NVIDIA GeForce RTX 4070, driver 620.85.02 |
| Display captured | `DP-2` 2560x1440, direct monitor capture (no portal dialog) |
| Engine | `gpu-screen-recorder` 6.2.1 |
| Media tools | ffmpeg / ffprobe n9.1 |
| Audio server | PipeWire through the PulseAudio API |
| App under test | `laqtah` installed at `~/.local/bin/laqtah`, `Laqtah 0.1.0 (contract 8)` |

The previous controller process was still on contract 7 and refused the contract-8 client
(`Broken pipe`). It held no capture (11 MB RSS, no GSR child); it was stopped and the installed
controller restarted. Old `settings.json` (contract 7, no codec/encoder) loaded with the
documented defaults `codec: h264`, `encoder: auto`; it is not rewritten until the next change.

## Capture and file layout

Settings: 2560x1440, 60 fps, H.264, `encoder: auto`, 12,000 kbps, 30 s replay, separate tracks,
`default_output` + `default_input`.

```bash
laqtah command '{"command":"start_capture","settings":{...}}'
# 12 s later
laqtah command '{"command":"save_clip","request":{"request_id":"validation-1","seconds":10}}'
laqtah command '{"command":"stop_capture"}'
```

Save reply: `duration_seconds: 11.516654`, `audio_track_count: 2`.

`ffprobe`:

| Stream | Codec | Detail |
| --- | --- | --- |
| 0 | h264 | 2560x1440, 60 fps, 11,937,461 bps |
| 1 | aac | 48 kHz stereo, `default_output` |
| 2 | aac | 48 kHz stereo, `default_input` |

Container duration 11.516654 s, size 17,219,704 bytes. The sidecar records the two track ids and
labels (`Devices: Default output`, `Devices: Default input`) with `is_combined: false`. Audio
streams are silent in this run (nothing was playing, microphone quiet), which is why their
average bitrate is ~2.3 kbps; durations match the video.

Clip: `/home/lion/Videos/Clip/Validation/clip-1a252225d1e-1df224a0.mp4`

## Editor and export

```bash
laqtah command '{"command":"open_clip","clip_id":"clip-1a252225d1e-1df224a0"}'
laqtah command '{"command":"export_clip","edits":{
  "clip_id":"clip-1a252225d1e-1df224a0",
  "trim_start":1.0,"trim_end":9.0,
  "tracks":[{"stream_index":1,"gain_db":-6.0,"muted":false},
            {"stream_index":2,"gain_db":0.0,"muted":true}],
  "duck_under_mic":false,"duck_stream_index":2,"version":1}}'
```

`open_clip` prepared both tracks with waveform peaks. Export reply: 8.0 s. `ffprobe` of the
export: H.264 2560x1440 60 fps, one AAC 48 kHz stereo track, 8.000000 s — the muted track was
excluded and the trim was applied.

Export: `/home/lion/Videos/Clip/Validation/Exports/clip-1a252228ff2-1eaa7f1e-export.mp4`

## AV1

Settings: 1920x1080, 60 fps, AV1, `encoder: auto`, 8,000 kbps, `default_output`.

Start and save succeeded. `ffprobe`: `av1` Main profile, 1920x1080, 60 fps, one AAC track,
6.583331 s.

Clip: `/home/lion/Videos/Clip/AV1 validation/clip-1a252239649-28221ae1.mp4`

## VP8/VP9 limitation

`gpu-screen-recorder --info` lists `h264`, `h264_software`, `hevc`, `av1` (and Vulkan/10-bit
variants), but no VP8/VP9. The live capability reply after the fix reports
`video_codecs: ["h264", "hevc", "av1"]`. A direct probe confirmed the engine's own message:

```text
gsr error: -encoder cpu was specified but a codec other than h264 was specified.
           -encoder cpu supports only h264 at the moment
```

Starting VP9 through Laqtah returns, without starting a capture:

```text
VP9 hardware encoding is not available on this GPU. The engine advertises no hardware encoder
for this codec. Select another codec or let the engine choose; Laqtah does not fall back silently.
```

This is correct no-silent-fallback behavior. The codec menu now reads GSR's `--info` through
`Capabilities::video_codecs` and offers only the advertised codecs, so this machine lists
H.264, H.265 and AV1 and does not present VP8/VP9 at all. Windows reports all five because its
FFmpeg backend can encode VP8/VP9 in software; the engine still validates the chosen encoder.

## Live per-source volume

While a capture with `default_input` was running:

| Point | `pactl get-source-volume @DEFAULT_SOURCE@` |
| --- | --- |
| before | `65536 / 100% / 0.00 dB` |
| after `audio_volume 60` | `39321 / 60% / -13.31 dB` |
| after `stop_capture` | `65536 / 100% / 0.00 dB` |

The change applied live and the pre-session level was restored on stop. The running session's
`status.settings.audio_volumes` stayed empty because the change updates the shared defaults and
the engine; the UI reads the defaults, so this is display-only. The test left a no-op
`{"id":"default_input","percent":100}` entry in the shared defaults.

### Output devices keep the speaker volume

GSR has no per-source gain, so the first implementation lowered the playback sink itself: moving
the default-output level down also made the speakers quieter. Output devices are now captured
through their monitor source and the level is applied there. Verified with the default sink
`Crossfade_Ch2`:

| Point | Sink (what you hear) | Monitor source (capture) |
| --- | --- | --- |
| before | 100% | 100% |
| after `default_output` 60 | **100%** | 60% |
| after stop | 100% | 100% |

Application streams have no separate capture volume in PulseAudio/PipeWire. Laqtah now leaves the
live app stream alone and applies the app's level to the saved audio track instead: the video and
the other tracks are stream-copied, only that track is re-encoded as AAC at the session bitrate,
and the file is replaced atomically. The app's playback is therefore untouched. The exception is
the compatibility-mix setting: the mix is captured from the live sources, so an app level is
applied live there or the mix would not reflect it. The Windows engine applies gain inside the
WASAPI read path and never changes playback either.

Verified with `cargo test -p laqtah-media --lib -- --ignored`: a generated file with two audio
tracks and a gain of 0.5 on one track drops that track by 6.0 dB, leaves the other track
unchanged, keeps the video stream copied and preserves the stream order. A live capture using
`app:speech-dispatcher-dummy` at 50% left the app's sink-input at 100% during the whole session,
recorded the 50% level into the session settings, saved a clip with the unchanged video and one
AAC track, and still showed 100% after stop.

## Application audio list

With Settings → Audio → Apps open, `capabilities` listed `app:Zen` only while Zen had an active
audio stream, and it disappeared after playback stopped. `app:WEBRTC VoiceEngine` was present
when its stream was active. No refresh button was pressed: the `pactl subscribe` watcher drove
the update. `audio_source_warning` was `null` because GSR also lists both names.

## Not exercised

- The global save shortcut (`Ctrl+Shift+F8`) and window/title-bar behavior: these need the real
  UI and a global key press, not the CLI.
- Audible audio content: both captured tracks were silent, so gain/mute correctness was verified
  by the export layout, not by listening.
- Portal capture: the run used direct `DP-2` monitor capture; the portal target still needs a
  dialog-driven pass.
- Windows: this pass says nothing about the Windows path.

## Test artifacts

The validation created `~/Videos/Clip/Validation/` (clip plus export) and
`~/Videos/Clip/AV1 validation/`. They are ordinary library entries and can be deleted by the
user; nothing in the app was changed to create them.
