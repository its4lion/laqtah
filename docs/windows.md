# Windows implementation plan — WGC + WASAPI + bundled FFmpeg

Status: **implemented in source, never built or run on Windows, not validated**. This Linux machine
cannot build or run the Windows capture path, and no Windows support is claimed anywhere in the
product until the validation gate at the end of this document has been completed and its evidence
is recorded. The active, validated target remains Linux.

This document replaces the earlier libobs direction; that abandoned approach is not part of the
build or validation instructions. The Windows engine will not host OBS, will not load OBS
modules, and will not link libobs.

## 1. Decision and boundaries

| Area | Decision | Reason |
| --- | --- | --- |
| Video capture | `Windows.Graphics.Capture` (WGC), driven from Rust | Native desktop/window capture, no OBS runtime |
| Audio capture | WASAPI shared-mode loopback, capture endpoints, and process loopback | One stack for system, microphone and per-app audio |
| Encode and mux | Bundled `ffmpeg`/`ffprobe` child processes | Hardware and software H.264, AAC, and real multi-track output |
| Replay | Our own ring of encoded fragmented-MP4 chunks in RAM, or a bounded file-backed ring for H.264/HEVC/AV1 Disk storage | Neither WGC nor Media Foundation provides a replay buffer |
| Global shortcut | `RegisterHotKey` plus a scoped key poll for push-to-talk | Native, no input-group/admin requirement |
| Tray and notifications | `Shell_NotifyIconW` and Windows toast notifications, with a tray-balloon fallback | Native Windows integration |
| Single instance | Named mutex plus a per-user named pipe to the running controller | Existing controller/UI split stays intact |
| Packaging | Bundle FFmpeg, FFprobe, the VC++ runtime and the optional RNNoise model | Users install no OBS, FFmpeg or developer tools |

Explicitly not part of this plan:

- libobs, OBS modules, the OBS frontend, OBS replay output, or an OBS installation.
- Media Foundation muxing. A Windows Media Foundation transcoder was used by the earlier
  `anomalyco/clip` capture experiment, but it is video-only there and is weak for the multi-track
  layout Laqtah needs. Media Foundation is not in the capture, encode or mux path.
- A second Windows replay engine based on `windows-capture`'s own recording helpers.
- Linux libobs, a cross-platform engine selector, or silent cross-engine fallback.

### Current implementation state

- `crates/laqtah-engine/src/engine/wgc/` implements the `Recorder` contract behind
  `#[cfg(windows)]`: WGC capture and pacing, WASAPI loopback/microphone/process capture, FFmpeg
  supervision, the fMP4 RAM/disk and Matroska RAM replay rings, save/remux, full-session
  recording, and the window/monitor picker. Codec and encoder selection maps to
  NVENC/QSV/AMF/software FFmpeg encoders.
- Full-session mode writes one continuous Matroska file (`.laqtah-<id>.mkv.part`) for every
  codec. Stop closes the audio pipes and video stdin, waits for FFmpeg to finalize the file,
  remuxes/probes it and atomically renames it to `Laqtah-<id>.mkv`. A source loss or forced stop
  preserves the readable `.part` file and never adopts it. This path is source-only until the
  Windows gate runs.
- RAM replay is unchanged. Disk replay for H.264/HEVC/AV1 uses a file-backed circular fragment
  ring (`engine/replay_disk.rs`); VP8/VP9 remain Matroska/RAM-only and are refused with an
  explicit error when Disk is selected. `laqtah-capabilities/src/windows.rs` reports
  `disk_replay_supported() == true`, so the controller's Auto policy can choose Disk.
- Remaining replay/session gaps: no Matroska/VP8/VP9 disk ring; neither replay nor the session
  writer has been exercised on a real Windows machine. The disk/index/parser unit tests run on
  Linux with synthetic fragments; Windows-gated tests type-check in the cross-build.
- `laqtah-capabilities/src/windows.rs`, `laqtah-controller/src/desktop_windows.rs`,
  `laqtah-ipc/src/*_windows.rs`, `laqtah-session/src/windows.rs`, `laqtah-storage`'s Windows
  branches, `laqtah-detect/src/windows.rs` and `laqtah-client` lifecycle have Windows backends.
- The Windows target has a Linux cross-build check path, but this revision's check is deferred
  until the single final verification run. Nothing has been linked or executed on Windows; a full
  MSVC link needs `link.exe`.
- Application audio sessions are enumerated from active WASAPI render sessions and revalidated
  by executable before process-loopback start, so a recycled process id cannot record another
  app. Per-source gain changes live, named pipes carry an owner-only DACL, and the controller
  writes the Start Menu shortcut that registers the toast AUMID. Clicking a toast while the
  controller runs opens the window. Cold activation from a stopped process still needs a
  registered COM activator.
- The Windows microphone meter uses a bounded WASAPI capture worker with the same peak/RMS
  smoothing as Linux. It is source-only and needs a real capture endpoint to validate.
- Media commands resolve `ffmpeg.exe`/`ffprobe.exe` next to `laqtah.exe` first, then fall back to
  the platform name. This covers probe, thumbnails, playback, editor export and the selftest
  without changing the user's `PATH`.
- `packaging/windows/laqtah.iss` and `packaging/windows/package.ps1` define the per-user package;
  neither has been executed, and the FFmpeg sidecars must be supplied from a pinned build.
- The checklist below lists what must be verified before a Windows build is meaningful.

### Reference notes that shaped the decision

- `anomalyco/clip`'s `src/capture_windows.rs` uses the `windows_capture` crate
  (`GraphicsCaptureApiHandler`, `CaptureControl`) to obtain WGC frames and hands them to a Media
  Foundation transcoder. Its header notes that it has **no audio yet**. That is useful evidence
  that WGC video works from Rust, but it is not a complete recorder and must not be treated as a
  multi-track reference.
- GSR describes itself as Linux-only (X11/Wayland, AMD/Intel/NVIDIA, libpulse audio). There is no
  Windows GSR binary to shell out to, so the Windows path must capture and encode itself.
  GSR's Flatpak and FFmpeg-patch details are Linux comparison material only, not Windows
  dependencies.
- `windows_capture` is the first crate to evaluate for the WGC video path because it wraps the
  frame pool and handler lifecycle. If its API cannot expose the frame timestamps, D3D11 texture
  or item re-creation hooks this plan needs, use the raw `windows` (`windows-rs`) WinRT and
  Direct3D 11 APIs instead. The `Recorder` contract must not be shaped around either wrapper.
  Do not use its `VideoEncoder`/`AudioSettingsBuilder` path: it writes one file and does not
  expose the encoded-fragment ring, per-source mapping or save-on-command semantics Laqtah needs.
- Window and monitor discovery belongs in `laqtah-capabilities`, not in the engine. The engine
  revalidates a persisted target at start; it never silently substitutes another one.

## 2. Provisional platform baseline

Do not publish this as a support matrix before the validation gate. It is the intended test
baseline, not a measured result.

- Windows 11 x64 is the primary validation target.
- Windows 10 x64 is the secondary target. Video and device audio require Windows 10 1803 or later
  because that is the WGC baseline; `GraphicsCaptureSession.IsSupported()` must be checked at
  runtime.
- Process-loopback audio is feature-gated. Microsoft documents
  `AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK` with a minimum build of 20348, while some
  documentation and community samples describe availability from Windows 10 2004 with a matching
  SDK. Treat 2004 as the intended floor, probe the actual build and API, and report app audio as
  unavailable when the call fails. Never substitute system loopback for a selected app.
- ARM64, HDR output, HEVC/AV1 output, elevated-window capture, protected content and Windows 7/8
  are not launch requirements. Capturing a window whose process has higher integrity than Laqtah
  may fail; report that instead of retrying with a broader target.

## 3. Module and process shape

```text
laqtah-controller (Windows backend)
  +-- capability discovery ----------------+
  |                                        |
  v                                        v
laqtah-capabilities                 laqtah-engine::engine::wgc
  EnumWindows / EnumDisplayMonitors     Recorder implementation
  IMMDeviceEnumerator                   WGC item + frame pool
  process list                          WASAPI capture threads
                                         FFmpeg child + replay ring

  UI/controller <--- typed IPC ---> controller process
```

Crate ownership:

| Work | Crate |
| --- | --- |
| Window/monitor/audio capability discovery, labels and ids, including active app sessions | `laqtah-capabilities/src/windows.rs` |
| `Recorder` implementation, WGC, WASAPI capture, FFmpeg supervision, replay ring | `laqtah-engine`, `src/engine/wgc.rs` and `src/engine/replay*.rs` |
| Global shortcut, tray, toast, activation, single instance | `laqtah-controller`/`laqtah-ipc` Windows backends |
| Game/window title detection | `laqtah-detect` Windows backend |
| Library, probing, editor, export | unchanged; they already use FFmpeg/FFprobe |

Threads inside one capture:

| Thread | Responsibility | Rules |
| --- | --- | --- |
| Engine command thread | `Recorder` calls, validation, state, shutdown order | Owns the session; never blocks on frame callbacks |
| WGC frame thread / callback | Receive `FrameArrived`, copy the latest texture, release the frame | Latest-frame-wins; never encode inside the callback |
| Video pacer/writer | Drop or duplicate to the requested fps, write raw frames to FFmpeg stdin | Constant frame rate; bounded queue; stop on broken pipe |
| WASAPI capture threads | One per selected source, shared-mode capture | Convert to 48 kHz stereo, apply per-source gain, fill gaps with silence |
| FFmpeg stdout reader | Parse fMP4 boxes, maintain the encoded ring | Hard byte cap; drop oldest whole fragments |
| Save worker | Snapshot ring, remux, probe, atomic rename | One save at a time; capture continues |
| Controller message thread | Hotkeys, tray, toasts, named pipe | No capture work and no UI blocking |

Use MTA COM on the capture and audio threads (`CoInitializeEx(..., COINIT_MULTITHREADED)` or the
equivalent `RoInitialize(RO_INIT_MULTITHREADED)`), release every WinRT/COM object on the thread
that created it, and never call `CoUninitialize`/`RoUninitialize` from a WinRT event callback.
No unbounded channel is allowed between capture, encode and save.

## 4. Engine lifecycle (`Recorder`)

`start(settings, inbox)` is all-or-nothing. If any selected source cannot be opened, nothing is
left running and the settings are not accepted.

1. Validate `settings`: non-empty target, non-zero quality/fps, at least the requested audio
   sources resolved. Reject duplicate source ids and unsupported quality values before opening
   hardware.
2. Resolve `target_id` against a fresh window/monitor enumeration. A missing, ambiguous or
   protected target fails with its friendly label. Never fall back to a monitor or another
   window.
3. Resolve every `audio_source_ids` entry against fresh WASAPI/process enumeration. A missing
   device or app fails the start; never substitute the default device or all-desktop audio.
4. Check the OS features that are actually needed: `GraphicsCaptureSession.IsSupported()`,
   process-loopback availability for app sources, and the FFmpeg encoder chosen for this session.
5. Create the D3D11 device, the `GraphicsCaptureItem`, the `Direct3D11CaptureFramePool` and the
   `GraphicsCaptureSession`. Do not start capture yet.
6. Spawn FFmpeg with the video pipe and one named audio pipe per source. Wait until FFmpeg has
   opened its inputs and is ready to accept frames.
7. Start the WASAPI streams. Prefill the audio writers with a small amount of silence so the
   encoder does not starve while WGC produces its first frame.
8. Start the frame pool/session. Mark the recorder running.
9. On any failure in steps 1–8, stop in reverse order, close pipes and handles, kill the FFmpeg
   job, and return the original error with the source or stage that failed.
10. On success, set `sources` in track order, including labels, and set
    `has_compatibility_mix()` from `settings.has_compatibility_mix()`.

`save(seconds)` never stops capture. It snapshots the encoded ring, writes and validates one
file, and returns `SaveOutcome` with the file path and the measured request-to-confirmation
latency. The save is only claimed after the bytes are on disk and FFprobe confirms the expected
video and audio stream count. A full session refuses `save`; Stop finalizes the one continuous
file instead.

`stop()` in replay mode stops the frame pool/session, stops and joins the WASAPI readers, closes
FFmpeg stdin, waits a bounded time for FFmpeg to exit, then terminates the process job if needed.
Unsaved replay history is discarded; no file is produced. In full-session mode the order is
reversed: signal every producer, join the frame and audio threads so stdin and the audio pipes
close, wait for FFmpeg to write the Matroska trailer, then remux, probe and atomically rename the
file. A timeout or nonzero FFmpeg exit preserves the readable `.mkv.part` file and returns an
error naming it. All handles and COM objects are released in both modes.

`is_running()` is true only when the WGC session, all audio readers and the FFmpeg process are
alive. `lost_source()` returns the friendly label of the first lost target or source: a closed
window, a removed monitor, an invalidated endpoint, an exited app, or an encoder that stopped.
It never returns a substitute.

The Windows-facing engine code depends only on `laqtah-contract`; the Unix GSR/session crates stay
under `cfg(not(windows))` in the crate manifest. `laqtah-capabilities`, `laqtah-session`,
`laqtah-storage`, `laqtah-ipc`, `laqtah-controller` and `laqtah-detect` each provide their own
`cfg(windows)` branch; never link the Unix branch into the Windows engine.

## 5. Capture targets and the window picker

### Window enumeration

`laqtah-capabilities::capture_targets()` on Windows returns a mixed list of monitors and windows.
The window picker uses `EnumWindows` and keeps a window only when all of these hold:

- `IsWindowVisible(hwnd)` is true.
- `GetWindowTextLengthW(hwnd) > 0` and `GetWindowTextW` returns a non-blank title.
- `GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_TOOLWINDOW == 0`.
- `DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, ...)` reports not cloaked; this removes hidden UWP
  ghosts and windows on another virtual desktop that would otherwise appear selectable.
- `GetAncestor(hwnd, GA_ROOT) == hwnd`, so child controls are not offered as applications.
- `GetWindowThreadProcessId` returns a process that can be opened with
  `PROCESS_QUERY_LIMITED_INFORMATION`; `QueryFullProcessImageNameW` gives the executable name.
- The process is not Laqtah itself, and shell infrastructure windows (`Progman`, `Shell_TrayWnd`,
  `WorkerW`, etc.) are excluded.

The label is the title plus the executable basename, for example
`Elden Ring — eldenring.exe`. `native_width`/`native_height` come from the WGC item size or
`GetWindowRect`; they are display metadata, not a promise that the window can be captured.

The id is opaque and persistent:

```text
window:<percent-encoded exe basename>:<percent-encoded window class>:<percent-encoded title>
```

Process executable plus window class is the identity; the title disambiguates multiple windows
of the same application and is also the user-facing label. At start, enumerate again:
- exactly one visible match: use its current `HWND`;
- several matches and exactly one has the stored title: use it;
- zero or several without a unique title: fail with the stored label. Do not pick one at random.

`HWND` values are session-scoped and must never be persisted or used as the identity. A window
that is minimized, closed, on a locked desktop, or shows protected content may produce no frames
or black frames; this is a source failure, not a reason to switch to monitor capture.

### Monitor enumeration

`EnumDisplayMonitors` supplies `HMONITOR`s. `GetMonitorInfoW` with `MONITORINFOEXW` supplies
`szDevice` (`\\.\DISPLAY1`), `rcMonitor` and the work area;
`EnumDisplaySettingsW(ENUM_CURRENT_SETTINGS)` supplies the current pixel size and refresh rate.
`GetDpiForMonitor` (or a WinRT `DisplayInformation` query where available) supplies the scale for
labels only. The capture size is always the physical pixel size WGC reports; do not multiply or
divide it by the DPI scale.

The id is `monitor:<percent-encoded szDevice>` and the kind is `CaptureTargetKind::Monitor`.
At start, re-enumerate and match the device name exactly. A monitor that was unplugged, disabled
or moved to another adapter fails with its label; the engine never falls back to the primary
monitor.

Both target kinds use `CaptureTargetKind` as already defined: windows are `Window`, monitors are
`Monitor`. The Linux `Portal` kind is never produced by the Windows backend.

### WGC item and frame pool

- Create `GraphicsCaptureItem` with `IGraphicsCaptureItemInterop::CreateForWindow(hwnd, ...)` or
  `CreateForMonitor(hmonitor, ...)`. The interop factory is obtained through
  `RoGetActivationFactory`; this is one of the places where the raw `windows` crate may be needed
  even if `windows_capture` is used elsewhere.
- Create a hardware D3D11 device with `D3D11_CREATE_DEVICE_BGRA_SUPPORT`, wrap it with
  `CreateDirect3D11DeviceFromDXGIDevice`, and pass the WinRT `IDirect3DDevice` to
  `Direct3D11CaptureFramePool.Create`.
- Request `DirectXPixelFormat::B8G8R8A8UIntNormalized`, two or three buffers, and the item's
  current size. Handle `GraphicsCaptureItem.Closed` and `SizeChanged`; on resize recreate the
  frame pool and restart the session.
- `FrameArrived` calls `TryGetNextFrame`, copies the texture to a staging texture or a reusable
  destination, and releases the frame promptly. The encoder never holds a WGC frame.
- Cursor and border options: expose cursor capture; on Windows 11 set `IsBorderRequired` if the
  user wants the yellow capture border. Defaults must be explicit and tested.
- Validate multi-GPU behavior: the D3D11 device must be usable with the item. If the window is on
  another adapter and the frame pool cannot copy, fail with a clear adapter error; do not fall
  back to WARP silently.
- WGC provides no audio. Audio is a separate WASAPI path joined to the video timeline by the
  pacer and the silence-fill rules below.

## 6. Audio capture

### Endpoint discovery

`laqtah-capabilities::audio_sources()` uses `IMMDeviceEnumerator::EnumAudioEndpoints` for both
`eRender` and `eCapture`. For every active endpoint read:

- `IMMDevice::GetId` for the opaque endpoint id;
- `IMMDevice::OpenPropertyStore` and `PKEY_Device_FriendlyName` for the label;
- the data flow to classify it.

Mapping to the existing contract:

| WASAPI source | Engine id | `AudioSourceKind` |
| --- | --- | --- |
| Render endpoint, loopback capture | `wasapi:output:<endpoint id>` | `Output` |
| Capture endpoint (microphone) | `wasapi:input:<endpoint id>` | `Input` |
| Default render endpoint, resolved at start | `default_output` (also accepts `wasapi:default-output`) | `DefaultOutput` |
| Default capture endpoint, resolved at start | `default_input` (also accepts `wasapi:default-input`) | `DefaultInput` |
| Process loopback for one application | `wasapi:app:<exe basename>:<pid>` | `Application` |

The default endpoints are resolved when the capture starts. If the user changes the Windows
default device, the current capture keeps the old resolved endpoint and `lost_source()` names it
if it disappears; do not silently switch mid-recording. The next start resolves the new default.

An app source is identified by executable basename plus the process id observed during
discovery. At start, read the current image name for that pid and require the basename to match;
a recycled pid fails the source with its stored application name. If it is not running or the
process loopback activation fails, fail the selected source; never capture all desktop audio in
its place. Process loopback includes the target process and its child processes by default. Some
applications, protected processes and anti-cheat services cannot be captured; report that.

### Capture streams

- Loopback: activate `IAudioClient` on the render endpoint, shared mode, with
  `AUDCLNT_STREAMFLAGS_LOOPBACK` and event-driven buffering. Windows 10 1703+ supports event
  callbacks for loopback; keep a polling fallback for older or driver-specific failures. Loopback
  produces no packets while the endpoint is silent, so use `IAudioCaptureClient::GetBuffer`'s
  `pu64QPCPosition` to detect gaps and write silence for the missing frames. This is required for
  A/V sync; simply waiting for the next packet would shorten the audio track.
- Microphone: activate the capture endpoint in shared mode, request 48 kHz stereo float32 with
  `AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY` when the device's
  mix format differs, and read continuously. Handle `AUDCLNT_BUFFERFLAGS_SILENT` and
  `AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY` explicitly.
- Process loopback: call `ActivateAudioInterfaceAsync` with
  `VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK`, an `AUDIOCLIENT_ACTIVATION_PARAMS` of type
  `AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK`, `PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE`
  and the target pid. The completion handler is implemented in Rust and runs on an MTA thread.
  Feature-detect this path and surface a precise "application audio is unavailable on this
  Windows build" error rather than degrading to device loopback.
- Each captured stream is normalized to 48 kHz, stereo, signed 16-bit little-endian before it is
  written to FFmpeg. Resampling and channel up/down-mix happen in the WASAPI layer so every FFmpeg
  audio input has one declared format. A short fade is applied when a stream starts, stops or is
  gated to avoid clicks.

### Per-source volume and push-to-talk

`CaptureSettings::audio_volume(id)` returns a percentage (100 is unity, up to 150). Apply it as a
linear gain in the WASAPI read path before the sample is written to FFmpeg:

```text
gain = percent / 100.0
```

Do not call `IAudioEndpointVolume` or `ISimpleAudioVolume` to implement this: changing device or
session volume changes what the user hears, and loopback is a capture of the post-mix stream.
The gain is a recording-only software stage. If the contract ever permits changing the level
during a session, ramp the gain over a few milliseconds; the current contract applies changes to
the next session.

Push-to-talk gates the microphone stream. The gate is a sample-level decision in the microphone
reader: pass samples while the key is held, write silence otherwise, and ramp the transition.
The controller owns the key state.

`RegisterHotKey` is sufficient for a press-only save shortcut, but it does not deliver a key-release
event for push-to-talk. For PTT, poll `GetAsyncKeyState` for the one configured virtual key on the
controller's shortcut thread (or use a low-level keyboard hook only with explicit user consent).
Polling a configured key is not a keyboard logger; do not monitor any other key and do not add a
hook by default. If the user changes the PTT binding while recording, release the old gate and
start the new one.

### Settings microphone meter

Settings → Audio uses a separate short-lived WASAPI capture client, not the recorder. The worker
opens only the selected `default_input` or `wasapi:input:<id>` endpoint, polls a bounded number
of packets, downmixes them to mono and feeds the shared peak/RMS smoothing used by Linux. Two
seconds without a poll stop the client; Pause stops it immediately when a capture is about to
start. An unsupported id or activation failure is reported as an unavailable meter, never as a
zero level and never by opening another microphone. This is source-only until validated on real
hardware.

### Noise suppression

Noise suppression is an FFmpeg filter stage, not a WASAPI effect:

- `afftdn` is the first candidate to evaluate because it needs no model file and works on
  arbitrary input.
- `arnndn` with a bundled RNNoise model is the higher-quality candidate. RNNoise expects 48 kHz
  mono; resample/downmix into the filter and duplicate back to stereo after it.
- Apply suppression per selected microphone source, before the track encoder and before the
  compatibility mix is computed. Never process an output-loopback or app source unless the user
  explicitly enabled it for that source.
- The current contract has no per-source noise-suppression flag. Until one exists, do not silently
  filter: ship the filter plumbing behind a setting and default it off. Measure the added latency
  and CPU cost on the validation machines before turning it on by default.
- Filtering happens at capture/encode time. The original recording therefore contains the filtered
  microphone; it is not a reversible editor effect. Document that consequence in the UI.

## 7. Encode and mux with bundled FFmpeg

`ffmpeg.exe` and `ffprobe.exe` are sidecars resolved from the installed application directory,
never from `PATH` and never from the current working directory. Resolve the canonical path once at
startup and reject a missing or non-executable pair with a setup error. Run FFmpeg in a Windows Job
Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` so a crash or forced quit cannot leave an encoder
orphan.

### Inputs

- One raw video pipe on FFmpeg stdin: `-f rawvideo -pix_fmt bgra -s <w>x<h> -framerate <fps> -i pipe:0`.
- One named pipe per audio source, created with `CreateNamedPipeW` and passed as a raw PCM input:
  `-f s16le -ar 48000 -ac 2 -i \\.\pipe\laqtah-<session>-audio-<n>`.
- A compatibility mix, when enabled, is produced inside FFmpeg with `amix` from the source inputs;
  it is not an extra WASAPI capture and is not encoded from a second device read.
- The video pacer writes exactly `fps` frames per second: duplicate the last frame when WGC is late,
  drop older frames when it is early. The audio readers write a continuous 48 kHz stream, filling
  silence for gaps. FFmpeg's constant-rate raw inputs then share a timeline without per-packet
  timestamps.

### Encoder selection

Probe the bundled build with `ffmpeg -hide_banner -encoders` and attempt the selected encoder at
start. The intended order is NVENC, QSV, AMF, then `libx264`. Hardware encoder availability must be
verified by actually initializing it, not by the encoder list alone.

Never silently fall back from a failed hardware encoder to software. The architecture requires
software fallback to be visible and opt-in:

- report the encoder that will be used in capabilities/status;
- if the selected hardware encoder fails, fail the start with the driver/encoder error and leave
  the user a deliberate software option;
- if software is selected, report it clearly and account for its CPU cost.

Launch baseline is H.264 SDR and AAC-LC. HEVC, AV1 and HDR are out of scope until separately
validated. Use a keyframe interval suitable for replay trimming (start with a two-second GOP at
the target fps; make it a tested constant, not an inferred value).

### Multi-track output

The FFmpeg command maps one video stream and one AAC stream per selected source, in the same order
as `Recorder::sources()`. When the compatibility mix is enabled, map the `amix` output as the
first audio track and the independent tracks after it, matching `has_compatibility_mix()`. The
controller probes the file and requires exactly:

```text
1 video stream
audio sources + (compatibility mix ? 1 : 0) audio streams
```

The Windows backend must not inherit OBS's six-mixer-track limit. AAC-in-MP4 supports more audio
tracks; the practical limit is a measured resource limit, not a copied constant. Report
`max_audio_tracks` only after the seven-source test below has passed, and keep
`tested_audio_tracks` honest.

Initial command shape (arguments are illustrative until measured):

```text
ffmpeg -hide_banner -loglevel error -nostdin
  -f rawvideo -pix_fmt bgra -s 1280x720 -framerate 30 -i pipe:0
  -f s16le -ar 48000 -ac 2 -i \\.\pipe\laqtah-...-audio-0
  ...
  -map 0:v -c:v h264_nvenc -preset p5 -tune hq -b:v 8000k -maxrate 8000k \
      -bufsize 16000k -g 60 -keyint_min 60 -sc_threshold 0 -pix_fmt yuv420p
  -map 1:a -c:a aac -b:a 160k ...
  -movflags +frag_keyframe+empty_moov+default_base_moof -f mp4 pipe:1
```

The exact encoder-specific options are chosen and recorded on Windows. `-nostdin` matters because
stdin is the video pipe. FFmpeg stderr is captured to a bounded log and its tail is included in
errors; it is not inherited into the controller's terminal.

### Performance and color notes

- The first implementation reads back BGRA frames and converts/scales in FFmpeg. Default 1080p30 is
  about 249 MB/s of raw video, which is testable. 1080p60 is about 498 MB/s and may exceed what a
  readback path can sustain; measure it before advertising 1080p60 on Windows.
- If measurement shows the readback is the bottleneck, add a GPU BGRA-to-NV12 conversion with
  `ID3D11VideoProcessor` (or a compute shader) before readback. Do not replace FFmpeg with Media
  Foundation to solve it.
- WGC can deliver frames at the monitor refresh rate, not the requested recording fps. The pacer
  is the only component that decides which frames are encoded; do not pass a variable-rate stream
  to a rawvideo input.
- Output is SDR. HDR capture/tonemapping is a later, separately validated feature.

## 8. Replay buffer and save path

This is the only custom core component. WGC supplies frames and FFmpeg supplies encoded bytes; the
ring owns the recent history and the save operation.

### Ring format

FFmpeg writes a fragmented MP4 to stdout with `empty_moov`, `frag_keyframe` and
`default_base_moof`. The stdout reader parses the ISO BMFF top-level boxes:

- keep `ftyp` and the initial `moov` as the immutable init segment;
- store every subsequent `moof` + `mdat` pair as one ring entry, keeping any `styp`, `sidx` or
  `free` boxes that belong to that fragment;
- parse `tfdt`/`trun` (or the equivalent sample tables) to record each entry's start decode time,
  duration, keyframe state and track presence;
- never split a `moof`/`mdat` pair; skip unknown top-level boxes only when their size is valid,
  and fail the session on truncation or an implausible box size.

In RAM each ring entry is a contiguous byte buffer plus metadata. A disk entry is a byte range
(offset and length) plus the same metadata. Both rings trim oldest complete entries so both
limits hold:

- retained video duration does not exceed the configured `replay_seconds` once enough history
  exists, and never drops below one complete keyframe fragment;
- total bytes stay under the configured memory budget, including the measured encoder/queue
  overhead.

While the buffer is filling, the retained duration is naturally shorter than `replay_seconds`;
the controller shows that estimate rather than claiming a full five minutes are ready.

A versioned `Ring` interface may use MKV/EBML clusters as a later container adapter, but fMP4 is
the first implementation. For an MKV variant, run FFmpeg with `-f matroska` and a bounded
`-cluster_time_limit`, keep the EBML header/Segment info as the init bytes and store whole
`Cluster` elements as entries; the final file is then `.mkv`, never a mix of the two containers.
Do not pretend a fragmented MP4 is a plain fast-start MP4: the final save step remuxes it.

### Full-session output

Full-session mode does not use the ring. FFmpeg writes one continuous Matroska file to stdout,
which the worker redirects into `.laqtah-<id>.mkv.part` in the capture inbox. Matroska is used
for every codec because a crash or forced stop leaves readable clusters; an unfinalized MP4 can
lose the index. On Stop, the worker closes the audio pipes and video stdin, waits for FFmpeg to
finish, probes the expected video/audio layout, remuxes for a seekable index, and atomically
renames the result to `Laqtah-<id>.mkv`. The controller then adopts it exactly like a replay save.

The session file is reported by `recording_path()` while it runs so a crash message can name it.
No `.part` file is adopted as a completed recording, and a failed start removes its own
intermediate file. The producer order (join capture and audio before waiting for FFmpeg) is what
lets FFmpeg finalize instead of being killed mid-write.

### Disk storage (H.264/HEVC/AV1)

When the resolved storage is Disk, `engine/replay_disk.rs` owns the encoded history instead of the
RAM ring:

- Complete `moof` + `mdat` fragments are appended to one circular temporary file named
  `.laqtah-replay-<pid>-<nonce>.fmp4` in the controller-provided inbox. Only a bounded index stays
  in memory: byte offset, length, start decode time, duration and keyframe state. The `ftyp` +
  `moov` init segment stays in memory because it is small and every save starts with it.
- The fragment area has exactly the configured byte cap. When the newest fragment reaches the end,
  the next append wraps to the start and reuses the space released by evicted entries. No live
  fragment is copied or compacted during capture, and the file never exceeds the cap.
- Time and byte limits evict from the front exactly like the RAM ring; the newest complete
  fragment is always kept. A single fragment larger than the cap stops the session with an
  actionable error instead of exceeding the cap or dropping history.
- Start preflights the volume and requires the byte cap plus 16 MiB of headroom. A refusal names
  the free space, the required space and the replay folder; it never falls back to RAM.
- A failed append (full volume, removed drive, I/O error) fails the capture with the underlying
  error and a "free space or choose RAM" instruction. History is not silently dropped.
- The file is removed on stop and on every failed start. The worker sweeps names containing
  `.laqtah-replay-` before each start, which also covers a controller or capture crash. A partial
  ring or a partial save snapshot is never adopted as a saved recording.
- Disk replay is restricted to the fragmented-MP4 codecs. Selecting Disk with VP8 or VP9 fails
  with "Disk replay is not implemented for VP8/VP9 yet"; it never substitutes RAM or another
  codec. The Matroska ring remains RAM-only.

### Save

`save(seconds)`:

1. Lock the ring and choose the newest entries covering the requested seconds. RAM copies the init
   segment and selected buffers; Disk streams the init segment and only the selected ranges from
   the ring file to the intermediate snapshot in bounded chunks. Release the lock before remuxing
   or probing.
2. Choose the newest entries covering the requested seconds, plus the keyframe entry immediately
   before the cutoff. If no keyframe/video entry exists, fail with "the replay buffer has no
   complete segment yet".
3. Write the snapshot to a uniquely named `.part` file in the controller-provided `inbox`
   (same filesystem as the final file). This is an intermediate fragmented MP4, not the product
   file. A failed disk snapshot write removes its partial `.part` file.
4. Remux with the bundled FFmpeg to normalize timestamps and produce a seekable file:

   ```text
   ffmpeg -y -hide_banner -loglevel error -i <snapshot>.part \
     -map 0 -c copy -movflags +faststart <final>.part.mp4
   ```

   Use `-avoid_negative_ts make_zero` only if measurement shows the remux preserves a non-zero
   start. Keep the fragmented snapshot if remuxing fails; it is still playable, but the controller
   must probe it before claiming a save.
5. Probe the candidate with the bundled FFprobe. Require one video stream, the expected audio
   track count, positive duration and approximately matching audio/video lengths.
6. Atomically rename the validated file to its final name in `inbox` and return `SaveOutcome`.
   If the final rename fails, keep the `.part`/snapshot and report the path rather than deleting
   the only copy.
7. Measure `reply_latency` from request receipt to the completed rename/probe. Do not stop the
   capture, do not reuse the ring for the output file, and do not let two saves write the same
   name.

The controller later probes the file again, adopts it into the library and writes the sidecar with
the source/track map. The engine's confirmation is necessary but not sufficient for a library
entry.

### Failure and shutdown rules

- An encoder exit, broken stdin/named pipe, WGC close, device invalidation or ring overflow that
  cannot evict safely fails the session. A disk ring append error also fails the session instead
  of silently shortening the replay. Report the source and keep any file already fully saved.
- A crash loses the RAM ring. A disk ring's temporary file is removed by the next start's
  `.laqtah-replay-` sweep; unsaved history is not recovered or claimed.
- A failed disk snapshot write removes its own partial `.part` file. A crash during a save can
  leave a `.part` snapshot in the capture inbox; the library excludes that folder from scans and
  never adopts a `.part` file. The private replay temp file is removed at stop even when the save
  path fails.
- A save is complete only after the final file passes the stream-layout probe. "The encoder said
  it wrote bytes" is not a save confirmation.

## 9. Capabilities on Windows

`laqtah-capabilities/src/windows.rs` implements a `cfg(windows)` backend. It returns the shared
contract types, including applications with an active render session:

- `capture_targets()`: monitors from `EnumDisplayMonitors`/`GetMonitorInfoW` and windows from the
  filtered `EnumWindows` picker above, with `CaptureTargetKind::Monitor` and `Window`.
- `audio_sources()`: WASAPI render endpoints as `Output`, capture endpoints as `Input`, default
  endpoints as the corresponding default kinds, and process-loopback applications as
  `Application`. Labels are friendly names; ids are the opaque ids above.
- `engine`: identify the engine honestly, for example `wgc+wasapi+ffmpeg`; `engine_version()` can
  report the bundled FFmpeg/FFprobe version plus the OS build, not a GSR version.
- `max_audio_tracks`: `None` until a real ceiling is measured. Do not copy OBS's six-track number.
- `audio_source_warning`: explain when process loopback is unavailable on the current build, when
  an app is protected, or when only a subset of devices can be opened.
- `qualities` and `replay_seconds_options`: shared constants, filtered by what WGC and the encoder
  can actually sustain on the machine.
- `disk_replay_supported()`: `true`. The controller fills `MemoryInfo.disk_replay_supported` from
  it, so RAM/Disk/Auto policies and the Settings storage list reflect the Windows disk ring. The
  flag is engine-wide; the VP8/VP9 restriction is enforced at start.
- `supports_session_recording`: `true`. The WGC worker has the continuous Matroska writer above;
  this remains a source-only claim until the real-Windows gate passes.
- `tested_audio_tracks`: `0`. The source has no measured Windows track ceiling; do not advertise
  a copied number.

Capability discovery is read-only and must not prompt for permissions, start a capture or leave
COM objects alive. It runs from a background thread and results are cached briefly so the tray and
settings UI do not enumerate on every poll.

## 10. Controller integration

All of this is Windows-only work behind `cfg(windows)`; none of it has been run on Windows.

### Global shortcut

Create a message-only window (`HWND_MESSAGE`) on a controller thread, call
`RegisterHotKey(hwnd, id, MOD_NOREPEAT | modifiers, virtual_key)` and handle `WM_HOTKEY`. Surface
`ERROR_HOTKEY_ALREADY_REGISTERED` with the requested chord and let the user choose another key.
Unregister on rebind and quit. Persist the effective accepted binding in the existing settings
store. `RegisterHotKey` is press-only; see the PTT polling rule in section 6.

### Tray

Use `Shell_NotifyIconW` with `NOTIFYICON_VERSION_4`, a `WM_APP` callback message, a native popup
menu, left-click activation and a taskbar-recreated handler. Keep the same actions as the Linux
tray: start, stop, save, open Laqtah, quit. Tooltip text must say "Laqtah" and show the real
recording/replay state, not a static label. The source opts into version 4 after adding the icon
and after Explorer recreates the taskbar, and disables Save replay while a full session owns the
file.

### Toast notifications

Use the WinRT toast APIs with a stable AppUserModelID. An unpackaged Win32 app needs a Start Menu
shortcut carrying that AUMID; the installer creates it. Clicking a toast activates the existing
single instance through the named pipe. If toast registration is unavailable (portable run,
missing shortcut, notifications disabled), fall back to a tray balloon via `Shell_NotifyIconW`
instead of failing the save flow.

Toast buttons beyond click-to-open are deferred. A WinRT "Open folder" button needs an
action-activation COM activator to receive the button callback; without one, the toast would
claim an action it cannot deliver. Until that activator exists, the toast opens the window and
the in-app saved notice offers "Show in library" and "Open folder". This is not cold activation.

### Single instance and activation

Hold a per-user named mutex such as `Local\Laqtah.Controller`. A second process that finds the
mutex connects to the controller's per-user named pipe, sends "activate"/"save"/"quit" as the
existing protocol requires, and exits. The first process restores and focuses the window,
respecting Windows foreground rules; do not use an input-attach hack. A second *UI* process must
not start a second controller or capture. The named pipe is per-user and must not be opened by
other sessions.

### Detection and autostart

- `laqtah-detect` on Windows can read the foreground window title and process executable with
  `GetForegroundWindow` + `GetWindowThreadProcessId` and map a best-effort game name. Detection is
  metadata only; it never blocks capture or save.
- Autostart is opt-in via the per-user `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
  entry, created only after explicit consent. The entry starts `controller run`, so login keeps
  the recorder and tray available without opening a window. No service, scheduled task or admin
  prompt.
- If the controller is elevated and the UI is not (or vice versa), activation and drag/drop may
  fail. Report the mismatch; do not claim support for mixed elevation.

## 11. Packaging and runtime provisioning

- Ship `ffmpeg.exe` and `ffprobe.exe` from one pinned build, next to the application. Record the
  exact version, source URL, configure flags and hash in the release evidence. The editor/export
  path must use the same binaries.
- Ship the VC++ runtime (or build with a static runtime) so no separate redistributable install is
  required. Verify on a clean Windows VM.
- Ship the optional RNNoise model only if `arnndn` is offered; record its license and hash.
- Register the AppUserModelID and Start Menu shortcut during install. Provide a clean uninstall
  that removes the shortcut, autostart entry and tray icon; never remove the user's library.
  `packaging/windows/laqtah.iss` (Inno Setup 6) installs per user, carries the `Laqtah` AUMID and
  deletes the optional `HKCU\...\Run` autostart value on uninstall;
  `packaging/windows/package.ps1` stages the binary, sidecars and hashes before compiling it. The
  controller also writes the same
  Start Menu shortcut on first run, so toasts work without a packaged install. Neither path
  downloads FFmpeg; the pinned sidecars are supplied explicitly.
- Media commands resolve FFmpeg/FFprobe from the installed application directory first. The
  package therefore must keep both sidecars next to `laqtah.exe` and must not rely on `PATH`.
- Review FFmpeg and model licenses before distributing binaries. The release notes must list the
  exact FFmpeg build and its GPL/LGPL status, plus source-provision obligations.
- No OBS installation, no `PATH` modification, no admin requirement and no Windows service.

## 12. Validation checklist (real Windows machine)

Nothing below has been run from this Linux checkout. Complete every item before changing any
status text. Until then the only accurate statement is "implemented in source, not validated".

### Prerequisites that must land first

The workspace type-checks for the Windows target through a Linux cross-build shim, and the
capabilities, controller, IPC, session, storage and detect crates have `cfg(windows)` backends.
Still missing before a real build is meaningful:

- A Windows 10/11 machine with MSVC, the Windows SDK and `link.exe` for a full workspace link.
- Bundled `ffmpeg.exe`/`ffprobe.exe` sidecars and the VC++ runtime staged next to the binary.
- A real install/uninstall run from `packaging/windows/laqtah.iss`, plus cold toast activation if it
  is kept in scope.

Do not "fix" missing pieces by adding a second binary or by linking Linux-only crates into the
Windows engine.

### Build gate

Run from a Windows 10/11 x64 machine with Rust stable MSVC, Visual Studio Build Tools and the
Windows 10/11 SDK:

```powershell
cargo fmt --all --check
cargo build --workspace
cargo nextest run --workspace --lib --locked
cargo nextest run -p laqtah-engine --lib --locked
cargo nextest list --workspace --locked
cargo clippy --workspace --all-targets -- -D warnings
```

Capture/lifecycle tests that need a display must skip with an explicit reason on a headless CI
machine, never fail silently. Record the toolchain (`rustc -V`), SDK version, Windows build,
GPU/driver and the bundled FFmpeg hash.

### Manual matrix

| Area | What to do | Pass condition |
| --- | --- | --- |
| WGC window | Capture a normal game window for 60 s | Stable frames, correct size, close/reopen handled, no black frames |
| WGC monitor | Capture a 1440p monitor for 60 s | Correct resolution/DPI, no crop, cursor option works |
| WGC loss | Close the captured window mid-recording | `lost_source` names it, capture stops, no monitor substitution |
| WGC resize | Resize the window | frame pool recreates without crash or lasting corruption |
| WGC multi-GPU | Window on the non-primary adapter | Either correct capture or a clear adapter error |
| Loopback | Play audio, mute/unmute, pause, resume | Continuous timeline; silence filled, no shortening, sync < 100 ms |
| Microphone | Speak, unplug, replug, disable | Correct track, invalidation reported, no device substitution |
| Process loopback | Capture a selected app on a supported build | Only that app tree is recorded; failure reported on old builds |
| Per-source volume | Set 50%, 100%, 150% and record | Level changes in the right track only; no system volume change |
| PTT | Hold/release the configured key | Mic opens/closes at the key edges, no clipped first syllable |
| Noise suppression | Enable `afftdn` and `arnndn` on a mic | Audible reduction; latency and CPU measured; no effect on other tracks |
| Encoders | NVENC, QSV, AMF and `libx264` | Actual encoder reported; failed hardware fails visibly, no silent fallback |
| Multi-track | Record 2, 4 and 7 sources plus compatibility mix | One video stream and exactly one audio stream per selected source/mix |
| Replay start | Start a 5 min buffer | State fills; retained history grows; no unbounded RAM growth |
| Disk replay start | Start a 5 min H.264 buffer with Disk storage | Temp replay file appears, stays under the cap, retained history grows; task manager shows the expected disk writes |
| Disk replay save | Save 30 s and 5 min from the disk ring | Playable file with correct tracks; source ring keeps running; temp file remains bounded |
| Disk replay cleanup | Stop, restart after killing the controller, and fail a start | Temp file removed on stop/failed start; stale `.laqtah-replay-*` swept on the next start |
| Disk replay refusal | Select Disk with VP8/VP9 | Error says disk replay is not implemented for VP8/VP9 yet; no capture starts, no RAM/container fallback |
| Disk replay preflight | Start Disk on a volume below cap + headroom | Clear refusal names required and available space; no temp file is left |
| Disk replay full | Make the replay volume full during a Disk capture | Session stops with the append error and a free-space/RAM instruction; temp file is removed |
| Session start | Start a full session for 60 s, then stop | One `Laqtah-*.mkv`, expected tracks, capture state says Recording, no replay save is offered |
| Session crash | Kill the controller or FFmpeg mid-session | `.mkv.part` remains readable, is never adopted, next start is clean |
| Session stop failure | Fill the volume during a session | Stop reports the preserved file and no library entry is claimed |
| Mic meter | Open Settings → Audio, speak, change device, close the page | Real level follows speech, only the selected device opens, closing the page stops it |
| Mic meter paused | Open the meter, start a capture | Meter client stops before the recorder opens the microphone |
| Save 30 s | Save before the buffer is full | Playable file, correct short duration, capture continues |
| Save 5 min | Save under capture load | Playable file, correct tracks, start/end timing, latency recorded |
| Save repeated | Save twice in a row | Separate files, no ring corruption, no unbounded copy |
| Disk full | Save with the inbox on a full volume | Save fails clearly; capture is not reported as saved; original history remains |
| FFmpeg loss | Kill `ffmpeg.exe` mid-recording | Session fails with exit code/stderr tail; no orphan process |
| Hotkey | Register, rebind, conflict, quit | Bind accepted/rejected clearly; no stale registration |
| Tray | Start, stop, save, open, quit, restart Explorer | Actions work; version-4 icon survives Explorer restart; Save is disabled during a session |
| Toast | Save and stop a session, click each toast | Both notifications arrive with the `Laqtah` AUMID; click activates the existing instance |
| Installer identity | Install, open the Start Menu shortcut, uninstall | Shortcut carries the same AUMID as the toasts; uninstall removes the shortcut and autostart value but not the library |
| Single instance | Launch twice, run `controller run` twice | One controller; second process activates or exits |
| Crash | Kill the controller and FFmpeg | No orphan FFmpeg (job object); next start works |
| Clean install | Uninstall/reinstall on a clean VM | No dev tools, no OBS, no admin, codecs work |

### FFprobe checks for every saved file

```powershell
ffprobe -v error -show_entries stream=index,codec_type,codec_name,channels,sample_rate,duration `
        -show_entries format=duration -of json <file>
```

Require one H.264 video stream, the expected number of AAC audio streams, positive durations, and
audio/video duration difference within the measured tolerance (target ≤ 100 ms; record the actual
value). Play the file in Windows Media Player, MPC-HC or mpv and in Laqtah's own viewer, then run
an editor trim/gain/export and compare track order.

### Evidence to record

Record the results (not a support claim in README) with:

- Windows edition/build, CPU, GPU, driver, audio devices, display modes;
- Rust/SDK versions and the bundled FFmpeg build hash;
- WGC capture sizes/fps and measured dropped/duplicated frames;
- WASAPI source list, loopback/mic/process-loopback results and measured drift;
- encoder used, CPU/GPU/RAM during a 5-minute buffer and a save;
- save latency for 30 s/full buffer and repeated saves;
- exact FFprobe output and stream map, plus editor export result;
- every failure and the exact error shown to the user.

### Exit criteria

Only after all of the following are true may the status in `docs/README.md` change:

1. The full Windows build and test gate passes on Windows 10 and 11.
2. A 5-minute replay saves a playable multi-track file under capture load.
3. At least one hardware encoder and the software fallback have been exercised and reported
   honestly.
4. Device loss, app loss, encoder loss and disk-full paths produce actionable errors with no
   substitution and no orphan processes.
5. The editor opens, previews, trims, balances and exports the saved file.
6. The installed package works on a clean VM without OBS, FFmpeg, a developer toolchain or admin
   rights.
7. The evidence is recorded and the exact minimum supported Windows build is stated.

Until then: **Windows support is not claimed. The source is type-checked, not validated.**

## 13. Risks and open questions

- `windows_capture` API stability and whether it exposes enough of the frame pool/texture
  lifecycle. The raw `windows` crate remains the fallback.
- WGC behavior on minimized windows, protected content, multi-GPU systems, HDR displays and
  virtual desktops. Each needs an explicit error or limitation, not a silent fallback.
- CPU readback of BGRA at 1080p60. Measure before advertising that mode; GPU conversion is the
  planned mitigation.
- Correctness of the fMP4 box parser, fragment trimming and timestamp normalization. This code
  should be platform-independent where possible and unit-tested with generated fixtures on Linux,
  even though the capture path is Windows-only.
- Audio/video clock drift between WASAPI's QPC timestamps, WGC frame arrival and FFmpeg's
  constant-rate inputs. The silence-fill and frame-pacer rules are the first defense; measure the
  residual and document it.
- Process-loopback availability and permissions vary by Windows build and application. Treat it
  as a separately validated feature.
- `RegisterHotKey` cannot observe key release; the scoped PTT poll is required and must be tested
  in the installed app, including conflicts and focus changes.
- Toast registration for unpackaged apps depends on the Start Menu shortcut/AUMID. The tray
  balloon is a fallback, not feature parity.
- FFmpeg licensing and the exact redistributable build must be settled before release.
- Anti-cheat/game-hook compatibility is not promised. WGC is the supported video path; a game that
  cannot be captured is reported, not bypassed.

## 14. References

- [Windows.Graphics.Capture](https://learn.microsoft.com/uwp/api/windows.graphics.capture)
- [windows-rs samples](https://github.com/microsoft/windows-rs/tree/master/crates/samples/windows)
- [WASAPI loopback recording](https://learn.microsoft.com/windows/win32/coreaudio/loopback-recording)
- [Application loopback audio capture sample](https://learn.microsoft.com/samples/microsoft/windows-classic-samples/applicationloopbackaudio-sample/)
- [AUDIOCLIENT_ACTIVATION_TYPE](https://learn.microsoft.com/windows/win32/api/audioclientactivationparams/ne-audioclientactivationparams-audioclient_activation_type)
- [FFmpeg `afftdn`](https://ffmpeg.org/ffmpeg-filters.html#afftdn) and
  [`arnndn`](https://ffmpeg.org/ffmpeg-filters.html#arnndn)
- [windows-rs](https://github.com/microsoft/windows-rs)
- [windows-capture](https://github.com/NiiightmareXD/windows-capture)
- [gpu-screen-recorder (Linux-only)](https://github.com/dec05eba/gpu-screen-recorder)
- [`anomalyco/clip` Windows capture reference](https://github.com/anomalyco/clip/blob/dev/src/capture_windows.rs)
