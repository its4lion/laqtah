# Validation and release gates

Unchecked items below are release gates, not completed claims. Recorded runs cover only their named scope; planning/repository inspection is not runtime validation, and a
passing run does not imply that the entire checklist is complete.

## Evidence format

For every meaningful result, record:

- Build/commit and package identity, native dependency versions, and exact settings.
- OS/build, desktop/session, GPU/driver, display resolution/refresh/HDR mode, and relevant audio devices.
- Fixture or reproduction steps, requested behavior, observed result, and pass/fail/not-tested.
- Logs/measurements with personal paths, device identifiers, tokens, and clip contents sanitized as needed.

Keep future results with their milestone/test work; do not mark an unsupported hardware path as
passing because a software fixture or compile-only CI job passed.

## Initial platform matrix

| Environment | Availability | Required before claiming support |
| --- | --- | --- |
| CachyOS + KDE Plasma + NVIDIA | User's initial Linux setup; exact versions still needed | Packaged capture, audio selection, Wayland/X11 session recorded, shortcuts, five-minute replay, preview/export, UI lifecycle |
| Windows 11 | Available; exact hardware/build still needed | Installed runtime, WGC capture, WASAPI device/app tracks, FFmpeg hardware encoding, replay, shortcut, editor and lifecycle tests |
| Windows 10 | Available; exact hardware/build still needed | Verify the WGC/WASAPI build floors and the pinned FFmpeg runtime, then run the same end-to-end tests |
| Other KDE/GNOME/Hyprland/Sway/X11 Linux setups | Targeted, not yet verified | Test each relevant portal, shortcut, audio, playback, and package combination |
| Bazzite/Fedora Atomic | Desired compatibility, not yet verified | Run the actual package and permission/background/audio flow on the immutable host |
| AMD/Intel and hybrid GPUs | Desired compatibility, access not established | Hardware capture/encode, device/display switching, and playback tests; do not infer from NVIDIA results |

## Capture and replay

- [ ] First-run selection accurately identifies the captured window/monitor and selected audio sources.
- [ ] Default settings request 1080p30 and a 300-second RAM replay; the effective settings are displayed.
- [ ] Hardware encoding is actually active, not merely requested. Unsupported settings fail visibly.
- [ ] Before warm-up completes, saving returns available history and reports its actual duration.
- [ ] History/memory estimates are labelled as estimates; backend-enforced time/byte limits are not confused with preflight calculations.
- [ ] A fully warmed replay saves the correct recent interval, accounting for documented keyframe rounding.
- [ ] A fixture with visible/audible timestamps proves the clip corresponds to the save request, not a later job.
- [ ] Repeated completed saves work without capture interruption; presses while busy receive explicit feedback.
- [ ] The UI cannot display success before the backend's completed-save result and valid media metadata.
- [ ] Capture target, quality, audio selection, and duration changes explain buffer resets and refill state.
- [ ] Permission cancellation does not silently capture another target or disable a working configuration.
- [ ] A second app launch activates the existing instance rather than starting a second recorder.
- [ ] Backend crash/restart, lost portal sessions, display unplug, lock/unlock, and suspend/resume have visible recovery states.
- [ ] Quit releases owned encoders, sources, helper processes, IPC endpoints, and native resources.

## Audio-device separation

Prepare a real recording or fixture with one video stream, independently identifiable audio sources,
and, when used, a combined first track. Use distinguishable tones and timed markers so a swapped,
duplicated, delayed, missing, or silently mixed source can be detected.

- [ ] Enumerate real and virtual sources without a mixer-vendor-specific integration.
- [ ] Correctly distinguish microphone/input capture from output loopback/monitor capture.
- [ ] Test zero audio sources, one source, several sources, and the proposed maximum layout.
- [ ] Every selected device reaches its own correctly labelled stream; unselected devices do not.
- [ ] Reloaded settings preserve source identity/order where supported, not just the currently displayed name.
- [ ] Missing/replaced devices are flagged; another default microphone/output is never silently substituted.
- [ ] Unequal device sample rates/start times and silence are handled without steadily increasing drift.
- [ ] Removing/reconnecting an audio device produces a defined capture state and recoverable action.
- [ ] The combined compatibility track is not played or mixed alongside its separate components by mistake.
- [ ] Track-limit errors are shown before starting; do not advertise an unmeasured track ceiling.

## In-app editor

Use actual backend-produced files, not just separately imported audio files or a synthetic UI demo.
The important case is **multiple audio streams inside one replay container**.

- [ ] H.264/AAC playback works from the installed package on both platforms through the native
      decoder, and the picture is drawn in the interface.
- [ ] Opening a clip does not trigger an unnecessary full video transcode or load all decoded media into memory.
- [ ] Each separate source stream has a real waveform that aligns with known audible markers.
- [ ] Peak caching and zoom rendering use bounded data; five-minute multi-track clips do not require all full-file PCM buffers in JS.
- [ ] Play/pause, repeated forward/backward seeks, trim changes, and end-of-clip behavior keep all source audio aligned.
- [ ] Pause/seek waits for the necessary media rather than letting one source continue on an old position.
- [ ] Unequal gains, mute combinations, silence, and clipping/headroom behavior match the exported mix.
- [ ] Preview does not approximate independent changes by scaling the original combined track.
- [ ] The video transport and audio graph have one authoritative clock and measured drift handling.
- [ ] Undo/redo and reopening the editor restore trim/gain/mute changes without modifying the recording.
- [ ] Corrupt, unsupported, missing, zero-audio, or externally moved files fail with a useful message.

Set numeric synchronization/seek-responsiveness thresholds from M0 fixture measurements, record
them before feature implementation, and use the same fixtures as regression tests. Do not accept
"looks smooth" as the only evidence or promise an unmeasured frame rate.

## Export and file ownership

- [ ] Default export is a new H.264/AAC MP4 with the intended mixed audio and sensible playback metadata.
- [ ] Exported video/audio start at the chosen interval with no unexpected lead-in or progressive drift.
- [ ] Fast stream-copy output is only used when valid for the requested cut; exact cuts re-encode as necessary.
- [ ] Changing audio gain/mute never claims unchanged compressed audio was simply copied.
- [ ] Probe and full fixture-decode checks verify output duration, timestamps, stream layout, and decodability.
- [ ] Original recordings and their separate source tracks remain byte-for-byte unchanged after editing/export.
- [ ] Name collisions, existing destinations, Unicode/spaces, and paths across filesystem boundaries are safe.
- [ ] Cancellation, full disk, permission errors, and encoder failure leave existing user files untouched.
- [ ] Indexing or game-folder organization failure does not discard a completed recording.
- [ ] Manual deletion requires an intentional user action; no quota/retention job deletes saved clips.
- [ ] Cache eviction is confined to known derived cache files and cannot delete originals, exports, or unrelated media.

## Lifecycle and performance

Measure the whole relevant process group, including engine and helper processes. Keep
shared-memory accounting consistent; do not compare one Rust process with a competitor's total tree.

Test at least these states:

1. Recorder-only cold start and empty replay history.
2. Recorder with a full five-minute buffer.
3. Save in progress and repeated completed saves.
4. Editor opened, clip playing, and rapid seeking with several audio sources.
5. Editor closed after repeated open/play/close cycles.
6. Export running during capture with bounded job concurrency.

Collect:

- Process-tree memory (appropriate RSS/PSS/private-memory/working-set measures), peak save/export memory, and VRAM.
- CPU usage with its normalization documented; GPU render/video-encode/video-decode activity.
- Game frame-time distribution and 1% lows versus the same workload without recording.
- Save acceptance/completion latency, actual retained history, preview seek latency, and measured A/V offset.
- Cache/job queue sizes and behavior over a long session, not just immediately after startup.

- [ ] Run at default 1080p30 and a higher supported user-selectable profile.
- [ ] Run a session long enough to expose clock drift and leaks; include an initial one-hour soak plus repeated UI cycles.
- [ ] Closing/crashing the editor leaves recording and the global save shortcut functional.
- [ ] UI decoding/audio/GPU resources and jobs release when the editor exits; no hidden editor process remains.
- [ ] Observed steady-state and peak memory agree with a bounded design; growing replay/save copies or caches are investigated.
- [ ] Publish actual baseline results before setting release claims; no inferred savings from language or installer size alone.

## Installation, permissions, and security

- [ ] Test from a clean install without separately installed OBS/FFmpeg and without developer PATH settings.
- [ ] Linux capture, portal permissions, source enumeration, shortcut registration, output access, and playback work inside the intended package.
- [ ] Windows runtimes/native modules are provisioned by the installer without user terminal commands.
- [ ] Login autostart is opt-in; reboot/session restoration does not cause unexpected capture or repeated broken launches.
- [ ] Test a Linux desktop without a tray host and a desktop where a chosen shortcut is reserved.
- [ ] Rebinding is accepted and persisted only after actual registration; the UI reports the effective binding.
- [ ] IPC is current-user-only; unsafe paths, malformed requests, and unrestricted command execution are rejected.
- [ ] The interface reads only the recording library and the editor cache, and a path outside
      them is refused.
- [ ] Native binaries/modules come from pinned, verified sources; DLL/library search paths cannot be redirected casually.
- [ ] Offline capture/edit/export does not require login, telemetry, tunnels, model downloads, or upload providers.
- [ ] Diagnostic export excludes credentials and unnecessary personal/device/path information.
- [ ] Dependency licenses, notices, required corresponding source, and release provenance are reviewed before distribution.

## Automation versus real-machine testing

Automate pure state/configuration/edit-model tests, metadata/stream mapping, generated media fixtures,
export/filter behavior, cache/path safety, and suitable IPC/component tests. Build and package on both
platforms in CI where possible.

Keep real-machine capture, GPU encoder availability, virtual-device behavior, portals, shortcuts,
native decoding, audio output, game impact, and suspend/display/device recovery as explicit
integration tests. Neither category replaces the other.
