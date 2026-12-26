# Changelog

All notable user-facing changes to Laqtah are recorded here. The newest release is at the top.
The in-app **What's New** panel and the update feed read this file; add an entry before tagging a
release.

## [Unreleased]

### Configuration

- User preferences now live in one TOML file, `config.toml`, in the application config
  directory: capture defaults, library folder, save keys, appearance, update channel and
  automatic-check choice, and onboarding completion. The old separate JSON settings files were
  removed.
- The updater feed and update rules are built into Laqtah; Settings → Environment only chooses
  the Stable or Dev channel and whether automatic checks are enabled. Update check timing and
  skipped versions are internal runtime state.
- The default library folder is `~/Videos/Laqtah` with library data in `.laqtah/`; editor edits
  live in `.laqtah/editor/`. Laqtah configuration, state and runtime paths now use `laqtah`
  instead of the earlier `clip` name.

### Playback

- The Editor opens from the clip viewer's **Open in Editor** button; the sidebar rail now lists
  Library and Settings.
- Clip names are now read-only in the viewer and come from the video filename. The in-app rename
  control and the `.title.json` title sidecar were removed; rename a clip in the file manager and
  Laqtah relinks it automatically.
- The clip viewer now uses Rune's native player instead of the custom playback surface. On Linux
  Rune loads GStreamer 1.0 at runtime; playback needs the GStreamer base, good and libav plugin
  packages.
- The viewer keeps the library visible behind a darkened stage: the clip sits in a rounded card
  and paging arrows flank the picture. A compact Facts inspector on the right shows NAME and
  GAME as stacked label-over-value facts alongside the date, duration, size and file. NAME is
  read-only and shows the video filename stem. GAME and FILE LOCATION are the final two facts and
  both are link rows with chevrons: GAME jumps to the library filtered to that game, and the FILE
  LOCATION row shows and opens the combined file path (folder and file name). A Delete button
  pinned to the bottom of the panel asks for confirmation before removing the clip and its file
  and returning to the library. Close is a red icon in the header, and clicking the empty stage
  around the clip card closes the viewer while the card and facts inspector keep their own
  clicks. The trim timeline stays under the video at all times: a timestamp ruler sits above one
  seamless filmstrip of midpoint-sampled frames, with white trim handles and the playhead
  overlaid. Filmstrip cells match the clip aspect ratio, are decoded off the UI thread into memory
  when the viewer opens (Rune's native thumbnails on supported desktops, a streamed FFmpeg pass on
  Linux), and are never stored on disk; long recordings sample nearest keyframes in parallel so
  the strip appears quickly instead of decoding every frame, and opening the viewer reads saved
  trim edits without computing waveform peaks. Playback audio is prepared on first play for per-track control and cached as WAV tracks. The video previews the frame while dragging a handle or seeking. Trim handles remain
  focusable sliders with an edge-time bubble, and playback and seeking stay inside the trim. While
  trimming, the full-source bar keeps both handles and dimmed context, while the video clock and
  seek bar show the trimmed range starting at 0:00; no extra selected or kept labels are shown.
  The viewer footer has a control row above the timeline with an **Audio** dropdown on the left
  and the Editor/Save trim actions on the right. The dropdown lists each saved track with its
  mute icon first and the track name after it, wrapping long device names and dropping the
  capture engine's `Devices:` and `Applications:` prefixes. Muting changes the mix
  immediately during playback through Laqtah's track mixer and is saved in the clip's edit model
  without committing pending trim changes, so the Editor and exports use it. Track controls stay
  disabled until the tracks load or while the recorder is offline; if direct track playback is
  unavailable, the viewer falls back to the default audio track and the dropdown says so. The
  timeline has extra left and right padding for the filmstrip and its outside trim handles, a
  divider line above it, and a thicker accent playhead line with a top handle; game-event markers
  are not shown.
  Save trim appears only when the trim changed and
  opens a small choice dialog with no default: **Update this clip** renders the trim and rewrites
  this clip's video file with progress, keeping the same library entry and switching to the
  updated clip with a short toast; **Save as new clip** renders a trimmed MP4 copy with visible
  progress, adds it to the library and switches to it when finished while keeping the original.
  After saving, the timeline, ruler, filmstrip, duration and playback span the new trimmed length.
  The video fills more of the viewer with compact transport controls over a soft bottom scrim on
  the picture itself; clicking the picture toggles play/pause, and the controls fade and slide
  away after 1.2 seconds of playback while any pointer movement animates them back in. The trim bar sits in its
  own full-width opaque dock along the bottom of the viewer with ruler ticks, a framed filmstrip
  and a clean playhead line. **Open in Editor** is a filled high-contrast button with an edit icon; no top bar repeats the
  game or duration. Play and mute use larger icons in
  the transport; volume zero shows the muted icon, raising the slider unmutes, and unmuting from
  zero restores the volume.

### First-run setup

- A four-step introduction on first launch: Welcome, Setup, Try and Done.
- Setup reuses the existing capture target, audio source and save key controls.
- Try explains saving and offers a test save once the replay buffer holds history; it never
  starts a recording or plays audio.
- Skip is available at every step. The choice is remembered in the app config directory, and
  Settings → Environment can run the setup again.

### Appearance

- A new Settings → Appearance section chooses System, Light or Dark, with Light and Dark also
  setting the native window colours.
- OpenCode, Neutral and Palette themes, with Ember, Ocean and Forest palette presets. The
  chosen appearance is remembered across launches.
- Rune is updated to its current component set: help tooltips follow the active theme, update
  notes render full Markdown, and the viewer facts, scrubbers and media controls use Rune's
  shared components. The viewer's trim timeline uses Rune's timeline state for frame math,
  ruler ticks, playhead and transactional trim drags while keeping Laqtah's filmstrip and
  outside trim caps.
- System, Full and Reduced motion choices. Reduced motion keeps controls instant and turns off
  the library's moving hover preview.

### Audio

- Settings → Audio now has two layouts: **All PC audio** records the default output, while
  **Separate sources** shows system outputs, device monitors and applications in one unified
  list. Each selected source still becomes its own track with its own volume, and the former
  Devices/Apps split was removed.
- The separate-tracks switch is now an explicit **Combined stereo mix** switch, and **Audio
  bitrate** can be chosen from 64 to 320 kbps per track for new recordings.

### Recording

- Settings → Recording is split into Capture, Replay buffer and Encoding cards, ending with a
  visual Replay memory card that shows the RAM gauge, replay length, maximum length, budget and
  headroom as a diagram instead of a text paragraph. The recording mode selector, capture target
  row, duplicate active-mode rows and status badges were removed; a compact header hint replaces
  them while recording.
- Pressing a save key while nothing is recording is a quiet no-op instead of marking the
  recorder as failed.

### Library

- Clip metadata, favorites and trim edits now live in one hidden `.laqtah/` folder inside the
  library root (`.laqtah/catalog.json`, `.laqtah/editor/`, `.laqtah/covers/`). Recordings stay
  ordinary video files with no visible `.json` sidecars. New recordings are filed as
  `Laqtah YYYY-MM-DD HH-MM.<ext>` with a numbered suffix on same-minute collisions.
- Renaming a game folder or video file in the file manager now relinks automatically on the next
  library refresh: OS file identity handles same-drive renames, and a sampled BLAKE3 fingerprint
  handles moves to another drive. Relinked clips keep their clip id, trim, favorite and recorded
  date. Ambiguous duplicate matches are never guessed.
- Library stills use smaller cards and adapt from two to eight columns, so a wide window shows
  six or more instead of four oversized cards.

### Desktop

- Settings now offers **Start at login**, which starts the recorder and tray quietly after login
  instead of opening another window.
- Settings → Environment has an **About** section with the running Laqtah and contract versions,
  the capture engine and the library root.

### Updates

- The update feed now defaults to the public GitHub feed and carries both Stable and Dev
  releases.
- Dev builds show the changes since the running build, with links to the merged pull requests.
- A release with a human-readable notes page offers **Open full notes**; a JSON dev-notes feed is
  not opened as a page.

### Windows source parity (not a support claim)

- Full-session recording now has a Windows source path that writes one continuous Matroska file,
  finalizes it on Stop and preserves an interrupted file without adopting it.
- The Windows microphone meter now reads the selected WASAPI endpoint instead of returning a
  placeholder, and the microphone mono downmix is applied after a save.
- Media commands resolve the bundled FFmpeg/FFprobe next to the installed executable, and
  application audio rechecks the selected executable before process-loopback capture.
- The tray uses `NOTIFYICON_VERSION_4`, disables Save during a full session, and the installer
  removes the optional autostart value on uninstall. Windows remains unvalidated until the gate
  in `docs/windows.md` runs on real hardware.

## [0.1.0] - 2026-12-10

The first Laqtah release: local-first game capture, a replay buffer, a clip library, a focused
editor and a native Rune interface.

### Recording

- Replay buffer and full-session recording, with the replay kept in RAM, on disk, or chosen
  automatically from the available memory and disk space.
- Configurable replay length, capture target, resolution, frame rate, codec, encoder and bitrate.
- Application audio, output devices and microphones as separate tracks, with a combined first
  track for ordinary players.
- Microphone level meter, mono downmix and per-source volume.
- Several save keys, each with its own clip length, plus a configurable primary key.
- Save sound, native folder actions and a watchdog that reports a failed save instead of leaving
  the recorder stuck.
- Automatic game detection and optional recording when a game starts.

### Library and editor

- A clip library grouped by date, with search, game filters, favorites, sorting and hover preview.
- A viewer with playback, seeking and per-track controls.
- A non-destructive editor: trim, gain, mute and solo, with undo and redo.
- Cached thumbnails, real waveform peaks and a normal playable MP4 export.
- Originals are never modified; exports use a distinct, collision-safe path.

### Desktop

- A native Rune window, tray menu, desktop notifications and single-instance activation.
- A save shortcut that is registered with the desktop and restored on the next launch.
- Settings for capture, audio, library, desktop integration and environment details.

### Updates and packaging

- Notify-only release checks, at most once a day and only while the recorder is idle.
- **Stable** and **Dev** update channels, a built-in public GitHub feed, and the ability to skip
  one version.
- A bundled **What's New** panel generated from this changelog.
- A reproducible Linux release tarball with per-file checksums, plus Debian, RPM, AUR and Nix
  packaging inputs.
- A release workflow that separates build, verification, signing and publishing, and publishes
  checksums and an update manifest with every release.

### Platform notes

- Linux is the active, validated target.
- Windows capture and packaging are implemented in source but have not been run on Windows from
  this checkout. No Windows runtime support is claimed.
