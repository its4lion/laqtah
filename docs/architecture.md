# Architecture

This is a Rust-controlled application using existing native media engines, not an all-Rust
dependency graph. Keep the app's interface independent of the recording engine.

## Component layout

```text
One installed application
|
+-- Background recorder/controller (Rust, no user interface at all)
|   +-- State, source configuration, shortcut handling, tray/status access
|   +-- Linux: managed GSR process and private control socket
|   +-- Windows: Windows.Graphics.Capture, WASAPI and a bundled FFmpeg child process
|   +-- Save completion, clip identity, metadata, notifications
|
+-- On-demand user interface process (Rust, Rune)
    +-- Gallery, settings, and single-clip editor
    +-- Private IPC client for recording commands/status
    +-- Direct file access for playback, no webview and no local http server
    +-- FFmpeg/ffprobe jobs, waveform peaks, thumbnails, export progress
```

The process split is justified by recording independence and reliable UI-resource release. Do not
add a broker, public API server, plugin system, or additional service layer. The precise Rust
package/binary layout is a foundation decision, not a reason to create many crates now.

**The application is pure Rust.** There is no webview, no HTML, no CSS, no JavaScript and no
Node.js in the installed product. Rust code orchestrates GSR on Linux and WGC/WASAPI/FFmpeg on
Windows; these native
dependencies do not become Rust-only libraries. Native synchronized preview remains a gate,
not a completed feature. There is no website.

### Source modules

Use one root `Cargo.toml` workspace, split into focused crates under `crates/`.
`laqtah-contract` holds the typed recording contract; `laqtah-storage` owns configuration,
settings and atomic file helpers; `laqtah-update` owns release channels, manifest parsing,
version comparison, idle gating and bundled notes; `laqtah-ipc` owns the private controller and
single-window
endpoints; `laqtah-media` owns the clip library, probing, editor, playback and exports;
`laqtah-session` supervises the GSR process; `laqtah-capabilities` discovers targets, audio
sources and qualities; `laqtah-engine` holds the platform `Recorder` contract and its GSR and
WGC adapters; `laqtah-detect` names the active game; `laqtah-client` is the typed controller
client and owned-process lifecycle; `laqtah-controller` runs the background controller, desktop
integration, diagnostics and selftest; `laqtah-cli` owns the only `laqtah` binary; `laqtah-ui`
is the Rune interface library called by that binary.

The UI uses the typed recording contract and private controller client. Lower crates must not
import the controller, CLI or UI. Use Rune's provided controls and layout components; do not
recreate them with custom drawing. Video surfaces and waveform lanes are the media-specific
exceptions.

Closing the window exits its UI process after persisting edits and releasing preview resources;
controller-owned recording and media jobs can continue. **Quit Laqtah**, from either the tray or
window, is whole-application shutdown: close the UI, cancel/wait for media work, finish an already
accepted replay save, stop capture/shortcut/detection/tray workers, and release the controller.
Saved recordings are never deleted by quit. Unsaved RAM history is discarded unless saved first.
On desktops without a tray host, launcher and notification access must keep the application usable.

The window retains all existing recording controls; the native tray is an additional control
surface, not a replacement. Both use the same recorder commands and field-merged, locked settings
transactions. Start, resume and automatic recording read the current shared defaults, rather
than silently starting with stale `capture.json` settings. Changes never restart a live buffer.

`crates/laqtah-ipc/src/ui_instance.rs` owns one private `ui.lock`/`ui.sock` endpoint per runtime, with a bounded
activation/quit queue. The UI holds that lock through its process teardown. Repeated launches,
tray commands and notification actions activate that owner; only an absent owner is spawned.
Shutdown accounts for owned UI children that have not claimed the lock yet and rejects new work
while quitting. It does not signal unrelated application processes or stop a different version
just to gain access to its socket.

Native freedesktop notifications belong to the controller so saves/errors remain visible without
the window. Closing the window produces recording/idle-specific titles and the approved body:
“You can use the tray icon to save a replay, stop recording, or quit Laqtah.” If the tray is missing,
the message instead explains the launcher fallback. Notifications suppress sounds, replace prior
messages by family and deduplicate repeated errors/close events. Notification actions use the
same single-window activation path; the saved notice also offers "Open folder", which opens the
clip's containing folder directly. A separate save feedback chime (Settings → Desktop) plays a
short success or failure tone while the notification itself stays silent. Private D-Bus
lifecycle coverage now passes; real-session
rendering and focus still need verification. External Wayland
activation tokens are currently passed to newly launched windows, while already-open windows
use the windowing system's normal native activation request and may be denied focus by the compositor.

## Platform engines

### Linux: GSR only

- Launch and supervise a specific owned process; do not signal all recorder processes by executable name.
- Pin and probe a minimum GSR version. Prefer its documented JSON Unix-socket IPC, including save
  completion/path replies, rather than signals plus directory polling.
- Use GSR's device/application discovery and repeated audio arguments for independent tracks.
  Application capture requires a compatible GSR/PipeWire setup; a failed app-discovery probe must
  not hide usable devices. Never broaden a selected application into whole-desktop audio.
- Try the portal/PipeWire route for rootless Wayland packaging. Direct monitor/KMS capture has
  different helper/privilege requirements and is not an invisible substitute.
- Verify PipeWire application/device access, portal restore behavior, and hotkeys inside the actual
  chosen package. A successful native development run does not establish Flatpak compatibility.
- GSR's portal capture has feature limitations, including HDR; HDR is not an MVP requirement.
- Watch backend exits and session/device changes. Expose actionable errors and a deliberate restart;
  do not silently fall back to CPU encoding or wider desktop capture.

There is no Linux libobs implementation, engine-selection UI, or automatic cross-engine fallback in
the MVP. The engine boundary is the `Recorder` contract in `crates/laqtah-engine/src/engine/` — the GSR port
(`crates/laqtah-engine/src/engine/gsr.rs`) implements it on Linux, the WGC port
(`crates/laqtah-engine/src/engine/wgc/`) implements it behind `#[cfg(windows)]`, and the engine
thread keeps everything platform-independent (saved-file validation, library filing) above that
line, so a second engine cannot change those rules.

### Windows: WGC + WASAPI + bundled FFmpeg

- Capture with `Windows.Graphics.Capture` from Rust; no OBS runtime, modules or installation.
- Capture audio with WASAPI shared-mode loopback, capture endpoints and process loopback. One stack
  serves system audio, microphones and per-application audio.
- Encode and mux with bundled `ffmpeg`/`ffprobe` child processes, one video pipe and one named audio
  pipe per source. Keep the replay ring in our process from encoded fragments.
- Full-session mode writes one continuous Matroska file, joins the producers, then lets FFmpeg
  finalize before remux/probe/rename. An interrupted file stays readable and is never adopted.
- Discover monitors and windows with native enumeration; resolve app audio sessions per process
  and revalidate the executable before process loopback so a recycled pid cannot select another
  app. The Settings microphone meter uses its own short-lived WASAPI client.
- Resolve bundled FFmpeg/FFprobe next to the installed executable; do not require `PATH` changes.
- Start with tested window/monitor capture. Game-hook/anti-cheat compatibility is not a universal
  guarantee.
- Hardware encoders require runtime capability checks. Software fallback must be visible and
  opt-in; never silently fall back.
- Native callbacks, shutdown order, and resource lifetimes require targeted tests despite Rust
  orchestration.
- Bundle FFmpeg, FFprobe, the VC++ runtime and the optional RNNoise model. Document the exact
  versions, origins and licenses.

Do not add libobs or a second Windows replay pipeline. The source implementation is not evidence:
`windows.md` defines the real-hardware gate, and Windows support is not claimed until that
gate is recorded.

## Shared recording contract

Agree the contract before parallel feature implementation. It needs:

| Group | Responsibilities |
| --- | --- |
| Capabilities | Capture targets, source types, codecs, supported quality modes, track limit, permission status |
| Configuration | Selected target, audio-source identities/order, replay duration, quality/bitrate, output root |
| Commands | Start, stop, save replay, list/refresh sources, validate/apply configuration, get status |
| Events | State changes, available-history value/estimate, save accepted/busy/failed/completed, source loss, engine errors |
| Save result | Request ID, actual saved path/clip ID, actual duration, track map, and error details when applicable |

Use versioned, typed messages and bounded queues. Never send raw video frames or full PCM streams
through the controller socket. Source identifiers are opaque and backend-specific; friendly labels
are presentation data. Save requests must not sit behind thumbnails or exports.

A source/quality change is an explicit state transition. Persist an accepted configuration, show any
buffer reset, and retain the old configuration when a replacement cannot be applied safely. Never
silently select another microphone, whole monitor, or encoder.

### Shortcuts and lifecycle

- Windows/X11: native shortcut registration, with conflicts surfaced in the UI.
- Wayland: GlobalShortcuts portal where supported; the X11 hotkey path does not cover Wayland.
- Test registration and rebinding in the installed package. Persist the effective accepted binding,
  including changes reported by the desktop portal.
- No raw keyboard monitoring or input-group requirement as the default solution.
- Autostart is optional and uses the platform's supported mechanism; no manual service setup.
  Linux writes one per-user XDG entry (`~/.config/autostart/laqtah.desktop`) and Windows one
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` value, both starting `controller run` so
  login never opens a second window.
- If a required desktop integration is unavailable, report the limitation honestly rather than marking
  that environment fully supported. A local Save button remains useful but is not equivalent to an in-game hotkey.

## Replay memory and saves

The default is **300 seconds of encoded history**, not 300 seconds of raw GPU frames.

Approximate video memory: `bitrate in Mbps × seconds / 8 = decimal MB`.

| Video bitrate | Five minutes of encoded video alone |
| --- | ---: |
| 4 Mbps | 150 MB |
| 6 Mbps | 225 MB |
| 12 Mbps | 450 MB |

Audio tracks, codec/driver surfaces, queues, and save-time allocations are additional. An illustrative
six-track layout at 192 kbps per track adds about 43 MB over five minutes. These are arithmetic
estimates, not measured whole-process budgets or final bitrate settings.

- Display an estimate when duration, bitrate, or track count changes.
- Use the engine's real budget controls: the Windows ring has an explicit byte cap; GSR needs a
  verified duration/bitrate policy and memory estimates unless the pinned version exposes an
  equivalent byte cap. Do not invent a hard-cap guarantee or add a second packet-buffer
  implementation to hide this difference.
- Validate the requested configuration against the budget, monitor observed use, and report when the
  budget prevents retaining the requested history. Label inferred history as estimated; saved-file
  duration is measured. Never claim five minutes are ready when they are not.
- Keep only bounded in-flight save work. If the engine is busy, say so instead of silently losing
  requests or accumulating unbounded copies of the replay.
- Confirm completion from the engine, inspect the resulting container/track metadata, then index and notify.
- Use collision-safe names and a same-filesystem staging/finalization strategy where needed.
- Preserve the recording and report a recoverable error if organizing/indexing fails after a successful save.
- On a crash, do not assume unsaved RAM history can be recovered.

## Audio layout and quick editor

### Recording layout

The optional compatibility layout is a combined first playback track followed by the independently
recorded sources. It defaults off for existing settings and is omitted with fewer than two sources.
Store an explicit stream map with clip metadata so source order and the combined track are not
guessed from labels. Preserve that map through montage; preview and edited export exclude the mix.
For a compatibility mix, reject overlapping application-plus-output-monitor selections rather than
silently double-counting or dropping an explicitly selected source.

Track capacity is backend-specific. GSR has no documented numeric ceiling on repeated audio
arguments, so Linux reports no fixed cap and still validates identities, duplicates and estimated
replay footprint (including an enabled mix). The validated source count is informational. Stock
The Windows path writes one named pipe per source and has no fixed mixer-track count; it reports
no ceiling until one is measured. Do not invent a ceiling for GSR or Windows, confuse tracks with
sources/channels, or infer unmeasured resource capacity from the absence of a numeric cap.

### Preview

- Draw the picture with a native decoder: FFmpeg produces frames that go straight into a
  texture. There is no browser in the loop, so there is no codec support to negotiate. The
  implementation shells out to the bundled FFmpeg for one frame at a time.
- Play the individual sources with a Rust audio stack, one stream per source, each with its own
  gain node. Preview the separate sources, not a pre-existing combined track, when individual gains
  are edited. Never play a combined track and its component tracks together.
- Use one authoritative transport clock in Rust with explicit seek, pause, buffering and drift
  handling. The clock drives both the picture and the audio sources.
- Extract per-source audio for playback while preserving the timing origin of the recording.
- Keep the decoded audio bounded. A five minute track is streamed or decoded in chunks, never
  held as a full float buffer per track.
- Generate real, multi-resolution waveform peaks in a low-priority native job. The peaks are
  rendered by the application itself, they are not a third party widget.
- Measure the drift between the audio clock and the picture clock and record it.

If native playback or synchronized audio fails the M0 gate, document the specific failure before
adding another media framework. Do not redesign the entire UI by default.

### Editing and export

- Keep a small Rust edit model: clip ID, trim interval, per-stream gains/mutes, and version.
- Undo/redo operates on that model. Originals stay immutable; edits persist as app-managed sidecar data.
- Use FFmpeg/ffprobe through direct argument arrays, not shell interpolation.
- First guarantee a correct, compatible mixed-audio export. Re-encode adjusted audio.
- Copy unchanged video only when the container/cut permits it. Arbitrary exact boundaries can require
  video re-encoding; do not claim every cut is lossless, frame-accurate, and sub-second simultaneously.
- Write a distinct temporary export, validate it, then promote it to its final new path. On failure or
  cancellation, leave the original and any pre-existing destination intact.
- Limit media-job concurrency and priority while recording. Export progress/cancellation must be real.
- Do not adopt a full NLE framework, GStreamer, or avio merely because it has more features; add a
  dependency only if a bounded evaluation shows it reduces the required work.

## Local data and permissions

- Use OS-standard configuration/cache locations and the user's chosen video-library root.
- First-run setup completion is a small `onboarding.json` in the configuration directory, not
  part of the recording contract. It records Done versus Skip and never stores captured media.
- Start with versioned JSON settings/edit metadata and a rebuildable media index/cache; a database is
  not an MVP requirement. Avoid two competing sources of truth.
- Use stable clip IDs rather than filenames as identity. App-managed rename/move operations update
  metadata; rescanning must still recover ordinary playable files without metadata.
- Prefer per-game folders under the chosen library root, with an unknown-game fallback and safe names.
- Never automatically delete saved clips, including imported or externally created media. Managed
  cache eviction is separate and must not traverse arbitrary user paths.
- Restrict IPC to the current user; use private Unix sockets/named pipes and validate requests.
- The interface reads only the recording library and the editor cache. No arbitrary path from the
  interface may reach the filesystem, and no command is built from interface input.
- Keep operational logs local, bounded, and sanitized for optional diagnostic export.

## Packaging and licensing

Test real packages early: Wayland portals, background permissions, audio discovery, codecs, source
restoration, hotkeys, and file access must work together inside the chosen sandbox/package.

Linux ships a reproducible tarball, Debian and RPM packages, and AUR/Nix inputs. The tarball is
the primary alpha format; AppImage/Flatpak are not promises of identical privileges or feature
parity. On Windows, provision required runtimes through the installer without terminal steps.
Pin, verify, and inventory bundled native components. Release checks are notify-only, use Stable
and Dev channels, and publish checksums plus an update manifest with every artifact.

Before distributing builds or copying third-party implementation code, resolve the application's
license, GSR's GPL obligations, the exact FFmpeg build's licensing, source availability, notices,
and redistribution conditions. Rust bindings do not remove the native components' obligations.

## Reference implementations and documentation

These are design references, not assertions of independently measured performance:

- [Vice reviewed source](https://github.com/splitshotz/Vice/tree/7e4b2a3bccc6e43285d095afe95d0d7fe3d0c84c): GSR device/track routing and FFmpeg processing.
- [Windows.Graphics.Capture](https://learn.microsoft.com/uwp/api/windows.graphics.capture): frame pool and session lifetime.
- [WASAPI loopback recording](https://learn.microsoft.com/windows/win32/coreaudio/loopback-recording): shared-mode loopback and process-loopback constraints.
- [GSR upstream documentation](https://git.dec05eba.com/gpu-screen-recorder/plain/README.md): replay storage, IPC, capture paths, and platform requirements.
- [GlobalShortcuts portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.GlobalShortcuts.html).
- [Rust audio output](https://docs.rs/cpal) and [FFmpeg decoding](https://docs.rs/ffmpeg-next).
- [Rune](https://github.com/anomalyco/rune): native window and component usage.

Reference implementations do not replace validation. Our waveforms and preview must use the
recorded independent streams, and adjusted source levels must agree with the exported result.
