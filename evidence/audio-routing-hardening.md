# Audio routing and desktop hardening — 2026-10-25

**Source implementation is in place; final verification is deferred at the user's request.**
The user approved the four priorities from the competitor review: application audio, removal of
the artificial Linux source cap, an optional compatibility mix, and installation/diagnostics/
shortcut hardening. This is not a release, packaged-capture or Windows support claim.

## Source changes

| Priority | Implementation |
| --- | --- |
| Application audio | GSR `--list-application-audio` discovery, explicitly typed `app:<name>` sources, refresh in Settings, persisted selection/order, and unavailable-source rows. Failed application discovery does not hide working devices. No virtual routing changes or automatic microphone selection. |
| No artificial Linux cap | `max_audio_tracks: None` for GSR, with `tested_audio_tracks: 7` as information. Duplicate/missing-source checks, quality validation and the existing 2 GiB footprint preflight remain. A real backend capacity, if present, includes the compatibility stream. |
| Optional compatibility mix | Off by default, including old settings. With at least two sources, GSR gets a first mixed expression plus all independent expressions. Sidecar metadata marks the mix and offsets source mapping correctly. Editor preparation/export exclude that stream; montage retains the map and rejects different partitions. |
| Desktop hardening | Locked source installs or staged executable installs without Cargo; dependency preflight; absolute, quoted desktop launcher; valid desktop categories. `clip doctor [--report <new path>]` and Settings → Desktop → Save diagnostics… provide private allowlisted reports. Shortcut setup is asynchronous, commits only accepted registrations, retains an existing key on failure, filters session signals, cancels stale setup, and handles closed sessions. Tray/shortcut saves request the configured replay rather than a hardcoded five minutes. |

Application names are the identities GSR exposes, not a promise of separate per-PID capture
for applications that share a name. Applications may become silent/close without being replaced
by desktop audio; initial selection still requires a discoverable source. No vendor-specific
Discord/game routing or virtual audio devices were added.

An application can already be present in an output-monitor stream. For the compatibility mix,
ambiguous application-plus-output-monitor selections are refused with a recovery message instead
of silently doubling sound or discarding an explicitly selected source. Apps plus input devices,
or device-only layouts, can use the mix. Device-bus overlap itself still requires user care.

Reports include dependency versions, aggregate discovery counts, session type and integration
availability—not recordings, audio-device/application names, personal paths, arbitrary settings,
log contents, shortcut text or portal tokens. Report creation uses `create_new` and mode `0600`;
it refuses existing destinations/symlinks. No diagnostic command starts/stops a controller,
captures media, binds a shortcut, installs packages or changes permissions.

The wire contract is now version 3. Old settings default the new mix option off, and existing
sidecars remain readable. A mismatched running controller is not automatically stopped: the user
must save/quit it before opening an updated build. The controller also retains the same game-
detection state that its detection worker updates, rather than an unused second state object.

## Preliminary evidence collected before the verification pause

These were targeted runs during implementation, not a final all-target/release gate:

- `tests/audio_tracks.rs`: **2 passed** on GSR 6.1.5 / `DP-2`. Seven device endpoints produced
  eight audio streams with a compatibility mix, seven prepared independent tracks, and a clean
  two-second stereo export. An application plus the explicitly selected microphone produced
  three recorded streams, two prepared independent tracks and the same export shape.
- Output summaries:

  ```text
  AUDIO_TRACKS_OK sources=7 captured=8 prepared=7 export_audio=1 export_duration=2.000s
  AUDIO_TRACKS_OK sources=2 captured=3 prepared=2 export_audio=1 export_duration=2.000s
  ```

  Each capture waited four seconds before saving; no audible signal was generated. Stream
  identity/labels/order, metadata, extracted files/peaks, export decode and unchanged originals
  were asserted. These are layout/path checks, not independently marked source-isolation tests.
- `tests/workflow.rs`: **8 passed**, including a generated-media test that excludes the
  compatibility stream, measures the requested gain without the extra mix leaking in, refuses
  edits that explicitly include it, and retains independent tracks after montage.
- Headless production Audio settings interaction test: **1 passed**. Seven selections,
  pointer and Tab/Space activation of the mix option, persistence, and disabled controls during
  recording were exercised. The fixture now focuses the view as production does and dispatches
  both key-down and key-up events. No compositor screenshot or desktop input injection was used.
- Installer fixtures: **2 passed** during implementation (staged install without Cargo to a
  Unicode/spaced prefix; missing dependency refuses installation before creating a prefix).
- Strict all-target/all-feature clippy passed before the pause; the desktop-entry category
  error found by `desktop-file-validate` was corrected and that validator passed.

## Pending verification

**2026-10-26 update:** the user resumed verification. Formatting, strict all-target clippy,
72 selected non-capture tests (including diagnostics, shortcut unit cases, headless Audio settings
and all eight media workflows), plus the locked Linux release build passed after the subsequent
tray/lifecycle work. See [the fresh scoped results and binary identity](tray-lifecycle.md).
Real audio/capture/native-window and installed smoke checks below were not rerun in that batch.

At the original 2026-10-25 pause, the attempted full serial suite was interrupted when the user asked to continue without further
compiling/testing. No full-suite result is claimed. No new release build, prefix installation,
release/installed smoke run or binary identity had been produced at that point.

- Re-run fmt, strict clippy and the full suite, then the locked release build and both smoke
  flows from the release and prefix-installed binaries.
- Run the new diagnostic CLI/privacy test and the new shortcut/lifecycle unit cases as part of
  that suite. Exercise the Save diagnostics… file picker in a real session when convenient.
- Re-run the audio tests with the subsequently added assertion that the first compatibility
  stream has the default-playback disposition; that assertion has not yet run.
- Exercise real portal registration, cancellation, rebinding, session loss and restored binding.
  No permission dialog was opened or in-game shortcut pressed for this change.
- Dependency bundling, clean-machine/sandbox installation, Windows, hotplug/recovery, independent
  source-isolation signals, drift, long captures, memory and game frame-time measurements remain
  separate gates. The source installer still requires GSR/FFmpeg/ffprobe to be provisioned.

An existing normal recorder was observed and left untouched after the pause; there was no active
Cargo or isolated capture-test process to stop. No Git operation, system package installation,
dependency addition, existing permission change, screenshot or audible-tone test was performed.
