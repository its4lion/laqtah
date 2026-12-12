# Changelog

All notable user-facing changes to Laqtah are recorded here. The newest release is at the top.
The in-app **What's New** panel and the update feed read this file; add an entry before tagging a
release.

## [Unreleased]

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
- System, Full and Reduced motion choices. Reduced motion keeps controls instant and turns off
  the library's moving hover preview.

### Recording

- Pressing a save key while nothing is recording is a quiet no-op instead of marking the
  recorder as failed.

### Library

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
- **Stable** and **Dev** update channels, a configurable HTTPS feed, and the ability to skip one
  version.
- A bundled **What's New** panel generated from this changelog.
- A reproducible Linux release tarball with per-file checksums, plus Debian, RPM, AUR and Nix
  packaging inputs.
- A release workflow that separates build, verification, signing and publishing, and publishes
  checksums and an update manifest with every release.

### Platform notes

- Linux is the active, validated target.
- Windows capture and packaging are implemented in source but have not been run on Windows from
  this checkout. No Windows runtime support is claimed.
