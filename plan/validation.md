# Validation and release gates

## Latest source slice: shared tray and whole-app quit (2026-10-25)

Verification resumed on 2026-10-26: formatting, strict all-target linting, 72 isolated non-capture
tests and the locked Linux release build passed. The production tray/notification adapters were
exercised on a private D-Bus bus, including tray Quit during capture/export and notification action
routing to an existing window endpoint. Details and exact scope:
[tray-lifecycle.md](../evidence/tray-lifecycle.md). Real-session notification rendering, Rune window
focus on Wayland, real capture/native-window/installed smokes and safe previous-version upgrades
are not signed off. This was a selected automated batch, not a full hardware/GUI-suite claim.

Unchecked items below are release gates, not completed claims. Recorded runs in the evidence log
cover only their named scope; planning/repository inspection is not runtime validation, and a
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

## Evidence log (recorded so far)

2026-10-23 — Linux dev machine (CachyOS/KDE/Plasma/NVIDIA, user's own session), single Cargo
package, no Git operations. Full command lines and exact outputs in
[evidence/native-application.md](../evidence/native-application.md#kit-adoption-sweep-and-hardening-2026-10-23).

| Gate | Result | This is evidence for | This is NOT evidence for |
| --- | --- | --- | --- |
| `cargo test --locked` (46/0, 7 blocks incl. native window + real capture under `CLIP_CAPTURE_TARGET=DP-2`) | Passed | Logic, media jobs, socket contract, window lifecycle in a dev build | Packaged behaviour; performance; portals in a sandbox |
| `cargo build --release --locked` | Passed | Release build | Anything above build success |
| Release `--smoke` / `--smoke --open` (dev install dirs) | `CLIP_SMOKE_OK` ×2 | The editor flow and gallery flow run to completion in the release binary | Portal/shortcut/permission dialogs in a real user flow |
| `packaging/linux/install.sh` to a prefix + packaged `--smoke` ×2 | Installed; `CLIP_SMOKE_OK` ×2 | The install script contents and the packaged binary's flows | Clean-machine install without a developer PATH; portal behavior inside a real package |
| fmt / clippy `-D warnings` | Passed | Code hygiene | — |

Still awaiting evidence per the checklist above: packaged portal/permission/shortcut behavior on
this machine, Windows validation (deferred by the user), performance/lifecycle measurements,
suspension/device hotplug, and any wider-hardware support claims.

### Six-track follow-up (2026-10-25)

| Gate | Result | This is evidence for | This is NOT evidence for |
| --- | --- | --- | --- |
| `tests/audio_tracks.rs`, real GSR 6.1.5 on `DP-2` | `AUDIO_TRACKS_OK sources=6 captured=6 prepared=6 export_audio=1 export_duration=2.000s` | Six explicit virtual sources survive capture, labels/source-order metadata, listing, waveform preparation and mixed export; original unchanged | Six independent marked signals, audible playback, long-run memory/drift, installed capture, more than six sources |
| Full serial suite, `CLIP_CAPTURE_TARGET=DP-2` | 47 passed, 0 failed; native and both capture suites ran | Existing logic/media/lifecycle gates plus the six-source path | Wider hardware/platform support |
| fmt, strict clippy, locked release build | Passed | Build/code hygiene | Runtime behavior beyond the recorded runs |
| Release + prefix-installed `--smoke` and `--smoke --open smoke-clip.mp4` | exit 0 and `CLIP_SMOKE_OK` ×4 | Gallery and muted editor/export flows in both binary locations | Clean-machine dependencies, sandbox portals, six-source installed capture |
| Installed capability query | `max_audio_tracks: 6` | The installed controller reports the raised tested limit | A measured engine ceiling or memory cap |

Settings and controller both consume the capability limit; no hardcoded three-track UI remains.
The existing 2 GiB footprint calculation remains an estimate. A fully warmed six-track memory
measurement still needs a separate approved run; the earlier five-minute RSS finding used three
sources. See [capture evidence](../evidence/f0.1-linux-gsr.md#six-track-extension-2026-10-25) and
[build/package evidence](../evidence/native-application.md#six-track-follow-up-2026-10-25).

### Application audio, cap removal and desktop hardening (2026-10-25)

Source implementation follows the four priorities approved after the competitor review. The
Linux cap is now absent rather than raised again; the seven-source validation count is
informational, and memory/source-identity validation remains. Compatibility streams are excluded
from editable source partitions. See [implementation and preliminary evidence](../evidence/audio-routing-hardening.md).

Targeted runs during the slice covered seven-device-plus-mix and app-plus-mic capture, eight media
workflows, a production settings pointer/keyboard/persistence test, and two installer fixtures.
**The full serial suite was interrupted at the user's instruction to defer further compiling and
testing.** Final suite, release/package smokes, diagnostic CLI run and interactive shortcut
validation remain pending; do not carry forward the previous slice's green release claims.
