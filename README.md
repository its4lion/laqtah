# Laqtah · لقطة

Local-first game clipper for Linux. Laqtah records quietly in the background, keeps a RAM
replay buffer, and saves the recent past on demand. Capture uses
[`gpu-screen-recorder`](https://github.com/dec05eba/gpu-screen-recorder) (GSR); `ffmpeg` and
`ffprobe` handle probing, editing, playback and export.

Laqtah has a native Rune interface. Rune is pinned to a git revision; because Cargo ignores a
dependency's own `[patch.crates-io]`, the workspace root patches the same crates (winit,
sctk-adwaita, parley_engine, wgpu-hal and naga) from Rune's repository at that revision. The
capture, controller, library and media crates are independent of the interface and are wired
to it through the typed client.

## Status

- Laqtah libraries live in `~/Videos/Laqtah`. User settings live in one unified TOML file at
  `~/.config/laqtah/config.toml`; library metadata and editor state stay inside
  `.laqtah/` in the library folder, and internal runtime state lives under
  `~/.local/state/laqtah/`.
- The Rune UI opens directly to Library. Hover over a sidebar icon to see its page name.
  Settings shows the active capture, library and desktop status.
- Laqtah uses the system's window frame and resize grips. The top bar groups the **Recording** menu
  and its status, replay settings, and a quality menu with separate resolution and frame rate controls. Open **Replay** to set or change
  the save shortcut. Approve the key in the desktop dialog. Change replay
  length or quality while the recorder is stopped. Open
  **Recording** to check the replay buffer, save a replay, or switch between a game window and a display.
- Library cards show cached thumbnails and recording details. Select a card to open the clip
  viewer over the library and trim on its in-memory filmstrip timeline while the video previews
  the frame. **Save trim** lets you rewrite this clip with the trimmed video or create a trimmed
  MP4 copy as a new library clip with progress, then **Open in Editor** to adjust gain or mute
  individual tracks and export an MP4. The selected length updates live while trimming, and after
  saving the timeline, ruler, filmstrip and duration match the resulting trimmed length. The
  viewer loads only the saved edit model; frames stay in memory (Rune's native thumbnails on
  supported desktops, a streamed FFmpeg pass on Linux), without extracting audio. Solo and preview mute
  apply during playback.
- In **Settings**, choose the capture target, quality, replay duration, bitrate, audio
  sources, and library folder. Recording changes apply to the next session. Manage the
  global save key under **Desktop**.
- A staged install was exercised on KDE Wayland with a short video-only replay, native
  viewer, and trimmed export. Private-bus lifecycle and generated-media integration tests
  cover tray actions, notification activation, and the mixed export. Live shortcut registration
  and long-run measurements remain pending.
- Windows is implemented in source (WGC + WASAPI + bundled FFmpeg) but has not been built or
  run on Windows from this checkout. The active and validated target remains Linux, and no
  Windows support is claimed until the gate in `docs/windows.md` is met.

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

- [docs/](docs/README.md) — product requirements, architecture, delivery and validation gates.
- [AGENTS.md](AGENTS.md) — workspace rules and the crate dependency direction.
