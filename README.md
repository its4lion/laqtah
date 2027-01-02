# Laqtah · لقطة

Local-first game clipper for Linux. Laqtah records quietly in the background, keeps a RAM
replay buffer, and saves the recent past on demand. Capture uses
[`gpu-screen-recorder`](https://github.com/dec05eba/gpu-screen-recorder) (GSR); `ffmpeg` and
`ffprobe` handle probing, editing, playback and export.

Laqtah has a native Rune interface. Rune is pinned to a git revision in
`crates/laqtah-ui/Cargo.toml`; the capture, controller, library and media crates are independent
of the interface and are wired to it through the typed client.

## Status

- Laqtah libraries live in `~/Videos/Laqtah`. User settings live in one unified TOML file at
  `~/.config/laqtah/config.toml`; library metadata and editor state stay inside
  `.laqtah/` in the library folder, and internal runtime state lives under
  `~/.local/state/laqtah/`.
- The Rune UI opens directly to Library. Hover over a sidebar icon to see its page name.
  Settings shows the active capture, library and desktop status.
- Laqtah uses the system's window frame and resize grips. The top bar groups the **Recording** menu
  and its status, replay settings, and a quality menu with separate resolution and frame rate controls. In the full-window editor the same top bar becomes the editor header (Library, assets toggle, clip title and metadata, centred frame aspect and blur toggle, Undo/Redo and Export) while keeping the Linux window buttons. Open **Replay** to set or change
  the save shortcut. Approve the key in the desktop dialog. Change replay
  length or quality while the recorder is stopped. Open
  **Recording** to check the replay buffer, save a replay, or switch between a game window and a display.
- Library cards use an image-first cinema layout on a uniform card surface: a flush 16:9
  thumbnail with the favorite star and duration overlaid, then the title and game/details below.
  The favorite star on each recording card toggles the star without opening the viewer. Select a card to open the clip
  viewer over the library, preview it, or save a simple trim. Deleting a clip moves its recording,
  catalog entry, favorite state, edits, covers and related drafts into `.laqtah/trash/`; the
  Library notice offers **Undo** to restore them together (using a unique restored filename if the
  original path is occupied). Deleting a standalone draft also moves its JSON to the trash with
  the same **Undo** action. Trash is purged automatically after **7 days** by default; the
  **Trash retention** selector in Settings → Library sits alongside **Storage limit** and offers
  Never, 1, 3, 7, 14, 30 or 90 days. **Open in Editor** opens the
  full-window Medal-style timeline editor and saves a standalone **Draft** card beside the
  recording in the library (dark placeholder, timestamped name, source details, **Open in
  Editor** and delete), so the original clip stays untouched and drafts can be continued from
  their own cards. The editor supports splitting clips into kept segments, trimming edges with live
  edge-frame preview, plain black space for trimmed-away time, drag whole clips along the
  timeline with snapping to 0:00/playhead/neighbours, select and Delete empty space to close
  it, a compact rail-free timeline that shows only tracks with content and always keeps trailing
  workspace after the edited content, auto-fitting the content plus workspace at 100% fit, with
  horizontal zoom (100%–1600%) and scrolling plus vertical track scrolling
  and a sticky ruler, resizable assets panel, inspector and timeline deck (auto-fitting to its tracks
  until you drag it) with double-click reset and saved panel sizes, a vertical-tool asset
  sidebar with Media (a searchable thumbnail grid of library clips and an Import or drag-file
  action that adds videos from anywhere on disk; drag a card onto the timeline to place it in
  empty space or snap after an occupied clip without cutting, with a floating thumbnail preview
  and drop guide),
  visual text style cards, a categorized sticker library, caption style presets,
  duplicate or delete parts, append another library clip as a new source,
  set per-segment speed, freeze frames or
  reverse playback, insert 0.5s/1s/3s/5s freeze frames at the playhead, add fade-black/fade-white
  transitions, transform each video span (scale, normalized X/Y offset and rotation) with an
  on-preview transform box, resize/rotate handles, snap guides, Reset/Fit/Fill actions and a
  side-tab inspector, add text overlays with drag positioning, interactive resize handles
  and motion keyframes, layer images, stickers, shapes and blur boxes with interactive resize
  handles, add or import captions (with `.srt` import/export), text, graphic and caption clips with
  persistent overlay layers (new clips take the first free layer, horizontal moves never re-pack
  rows, vertical drag changes layers, and clips on one layer cannot overlap), pick 9:16 / 16:9 / 1:1
  frame fill with optional blurred background from the editor header, undo/redo, right-click
  segment actions, arrow-key/Shift+arrow nudging with `0` transform reset, and export as MP4
  (**Exact**, **Fast** or **Discord**) or animated **GIF** at source, 4K, 1440p, 1080p or 720p,
  with frame-rate and quality controls, into the library or an Exports folder.
  The inspector's Audio page uses simple two-line recorded-track rows with a mute icon, volume
  slider and compact mono switch that work without detaching audio; segment audio fades still
  apply, legacy volume-automation keys still play, and existing keys can be cleared from the row.
  Muted tracks are
  silent in preview and export, while unmuted audio plays and exports as captured. Each video
  segment also has its own volume, fade-in and fade-out controls linked to its audio. Audio
  tracks and waveforms stay off the timeline until **Detach audio** is used; detached tracks
  then appear as compact lanes of independent clips with per-track colours and a floating
  badge/name chip. Waveform envelopes cache high-resolution signed min/max and RMS data, are
  drawn as crisp stepped peak columns with an RMS core, stay full-scale so quiet tracks stay
  flat instead of being normalized, and fill each detached clip under its label chip. **Detach audio** makes each track an independent timeline clip that can be trimmed by dragging its
  edges, moved with snapping, split at the playhead, deleted, or ripple-deleted to close the gap on
  its track without touching the video; detached clips keep their own volume and fade controls.
  **Relink audio** hides the audio lanes again and restores linked mode. The viewer can optionally overlay a waveform on its
  filmstrip timeline and pin the waveform source to any recorded track; its Audio menu uses
  flat two-line track rows with mute beside the volume slider and the waveform icon on the
  track line. There are no ducking,
  cleanup, loudness-levelling or
  voice-over controls in the editor. The typed protocol contract is version 40.
  Viewer trim/mute edits stay in `.laqtah/editor/`, while standalone drafts autosave under
  `.laqtah/drafts/` as you change them; deleted clips and drafts wait in `.laqtah/trash/` until
  restored, permanently removed, or auto-purged after the configured retention time. The viewer
  reads saved trim edits without extracting
  tracks; playback prepares cached audio tracks on first play for per-track muting, volume and
  waveform control. Preview mute applies during playback.
- In **Settings**, choose the capture target, recording mode (**Replay buffer** or **Full
  session**), quality, replay duration, bitrate, audio sources, library folder, storage limit and
  trash retention. The mode
  selector sits at the top of Settings → Recording, switches through the normal settings
  transaction, disables Full session when the capture engine lacks session support, and locks
  while recording. **All PC audio** records every detected playback output as its
  own track (the default output plus other playback devices); **Separate sources** selects
  explicit devices and applications, refreshes active app discovery, remembers recently seen
  apps, and warns when an app and output device can capture the same sound twice. Recording
  changes apply to the next session. Manage the
  global save key under **Desktop**.
- A staged install was exercised on KDE Wayland with a short video-only replay, native
  viewer, and trimmed export. Private-bus lifecycle and generated-media integration tests
  cover tray actions, notification activation, and the mixed export. Live shortcut registration
  and long-run measurements remain pending.
- Windows is implemented in source (WGC + WASAPI + bundled FFmpeg) but has not been built or
  run on Windows from this checkout. The active and validated target remains Linux, and no
  Windows support is claimed until the Windows validation gate is run and documented.

## Repository layout

```text
laqtah/
├── Cargo.toml               workspace manifest
├── rustfmt.toml
├── crates/
│   ├── laqtah-contract/     typed commands, replies, clip and edit data
│   ├── laqtah-storage/      config, settings, atomic storage helpers, ids
│   ├── laqtah-update/       release channels, manifest checks, version gating and notes
│   ├── laqtah-ipc/          private controller IPC and single-window activation
│   ├── laqtah-media/        library, probing, editor, playback and exports
│   ├── laqtah-session/      the managed GSR process
│   ├── laqtah-capabilities/ capture targets, audio sources and qualities
│   ├── laqtah-engine/       the Recorder contract and GSR/WGC adapters
│   ├── laqtah-detect/       active-window game naming
│   ├── laqtah-client/       typed controller client and process lifecycle
│   ├── laqtah-controller/   controller, tray/notifications, diagnostics, selftest
│   ├── laqtah-cli/          the laqtah binary and integration tests
│   └── laqtah-ui/           the Rune interface (library)
├── packaging/               Linux tarball, deb/rpm, AUR/Nix inputs and the Windows installer
├── docs/                    release notes and references
├── flake.nix                Nix package entry point
└── CHANGELOG.md             archived earlier changelog
```

Dependencies point downward; no lower crate imports the controller, CLI or UI.

## How it fits together

| Crate | Responsibility |
| --- | --- |
| `laqtah-contract` | Versioned typed protocol shared by the controller, CLI and UI |
| `laqtah-storage` | Paths, settings transactions, atomic writes and clip ids |
| `laqtah-update` | Release channels, notify-only feed checks, version gating and bundled notes |
| `laqtah-ipc` | Private `0600` controller socket and single-window activation |
| `laqtah-media` | Clip library, FFmpeg/FFprobe probing, audio peaks, playback, edit model and mixed exports |
| `laqtah-session` | GSR subprocess supervision and save/stop requests over its private IPC |
| `laqtah-capabilities` | Monitors/portals, audio devices, applications and quality options |
| `laqtah-engine` | Platform `Recorder` contract; GSR on Linux, WGC + WASAPI + FFmpeg on Windows (source only, unvalidated) |
| `laqtah-detect` | Turns the active window into a game name |
| `laqtah-client` | Typed controller client, socket discovery and owned controller startup |
| `laqtah-controller` | Owns the engine, library jobs, desktop tray/notifications, diagnostics and selftest |
| `laqtah-cli` | The only binary: interface, controller, commands, doctor and selftest |
| `laqtah-ui` | Rune interface library; uses the typed contract through `laqtah-client` and decodes the editor's preview through `laqtah-media` |

The controller is a separate long-running process. Saved recordings are ordinary files; one
hidden `.laqtah/` folder in the library root keeps their metadata and edits, and renamed files or
folders are relinked automatically. Edits never modify the original. The interface never talks to
the capture engine directly.

## Configuration

User preferences live in one TOML file: `~/.config/laqtah/config.toml` on Linux and
`%APPDATA%\Laqtah\config.toml` on Windows. It holds capture defaults under `[capture]`, the
library folder under `[library]`, save keys under `[shortcuts]`, appearance choices under
`[appearance]`, updater preferences under `[updater]`, and first-run completion under
`[onboarding]`. The update feed and update rules are built into the application; only the
channel choice and whether automatic checks are enabled are user preferences. Runtime state,
including update check timing and the last active capture settings, is app-managed under the
state directory rather than in the config file.

## Build and run

Requires a stable Rust toolchain. Real capture additionally needs `gpu-screen-recorder`, `ffmpeg`
and `ffprobe` on `PATH`. Clip playback uses Rune's native player, which loads GStreamer 1.0 at
runtime; install `gstreamer1.0-plugins-base`, `gstreamer1.0-plugins-good` and
`gstreamer1.0-libav` (or the distribution equivalents).

```bash
# workspace build
cargo build --workspace

# interface (starts the recorder if needed)
cargo run -p laqtah-cli

# background recorder only
cargo run -p laqtah-cli -- controller run

# one contract command against the running recorder
cargo run -p laqtah-cli -- command '{"command":"status"}'

# read-only environment report; no capture, permission prompt or controller launch
cargo run -p laqtah-cli -- doctor
cargo run -p laqtah-cli -- doctor --report /tmp/opencode/laqtah-diagnostics.json

# capture feasibility checks
cargo run -p laqtah-cli -- selftest --target DP-2 --report /tmp/selftest.json
```

## Checks

```bash
cargo fmt --all --check
cargo build --workspace
cargo nextest run --workspace --lib --locked
cargo nextest run -p laqtah-ui --lib --locked
cargo nextest list --workspace --locked

# headless UI render
cargo run -p laqtah-cli -- --snap /tmp/opencode/laqtah.png --scene library
```

`--scene` accepts `library`, `library-filtered`, `library-date-groups`, `editor`, `viewer`,
`settings`, `settings-saved`, `settings-appearance-system`, `settings-appearance-light`,
`settings-appearance-dark`, `settings-theme-neutral`, `settings-theme-neutral-light`,
`settings-theme-palette`, `settings-theme-palette-light`, `recording`, `recording-menu`,
`recording-game-window`, `saved`, `offline`, `onboarding-welcome`, `onboarding-setup`,
`onboarding-try` and `onboarding-done`.

Integration tests live in `crates/laqtah-cli/tests/`. The `app` suite checks that the CLI can
render the editor without starting the controller. Run the `lifecycle` private-bus fixtures,
`workflow` generated-media tests, and `audio_tracks` live-capture tests deliberately during
final validation. The live audio tests require a real graphical and audio session and play
test tones.

To validate a few seconds of real GSR replay capture with video only, select the monitor
explicitly. The fixture stores its recordings in a temporary private directory.

```bash
LAQTAH_TEST_CAPTURE_TARGET=HDMI-A-1 cargo nextest run -p laqtah-cli --test app --locked \
  -E 'test(the_gsr_selftest_saves_repeated_video_only_replays)' --run-ignored only
```

## Documentation

- [docs/releases/](docs/releases/README.md) — release notes, including Laqtah 0.2.0.
- [AGENTS.md](AGENTS.md) — workspace rules and the crate dependency direction.
