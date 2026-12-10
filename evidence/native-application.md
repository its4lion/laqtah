# Native application build — 2026-10-22

## Scope

The Linux application was built end to end in one Cargo package: a background recorder
process, a private controller socket, a saved-clip library, a native editor with real
waveforms, per-track gain and mute, trimming, undo/redo, and a mixed MP4 export.

## What was built

| Area | Where | What it does |
| --- | --- | --- |
| Contract | `src/core/contract.rs` | Versioned commands, replies, clip metadata with an explicit stream map, edit model, job status |
| Controller | `src/core/controller/` | Private `0600` unix socket, single-instance flock, bounded client count, engine thread that owns the capture process |
| Engine | `src/core/engine/` + `src/core/session.rs` | The `Recorder` contract with the Linux GSR port behind it; a Windows libobs port is scaffolded behind `#[cfg(windows)]` and fails loudly until it is validated |
| Discovery | `src/core/capabilities.rs` | Monitors, portals, and audio sources classified as microphone / output monitor / output |
| Library | `src/core/library.rs` | Per-game folders, sidecar metadata, stable clip ids, no overwrite on collision, explicit delete |
| Media | `src/core/editor/` | Per-source audio extraction with preserved offsets, cached peaks, validated mixed export with progress and cancellation |
| Preview | `src/core/playback/` | FFmpeg picture decode into a texture, bounded PCM mixer, one audio clock |
| Edits | `src/core/edits.rs` | Validated, persistent, undoable edit model; the recording is never modified |
| Desktop | `src/core/desktop.rs` | StatusNotifier tray and the GlobalShortcuts portal shortcut |
| Interface | `src/ui/` | GPUI Kit Sidebar, RadioGroup, Checkbox, Slider, Toolbar, StatusBar, Alert, GroupBox, Progress, Notification; custom drawing only for the picture and the waveform lanes |

## Verification

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Passed |
| `cargo clippy --all-targets --all-features --locked -- -D warnings` | Passed |
| `cargo test --locked` | 23 passed, 0 failed (27 with the skip-capable window and capture suites) |
| `cargo build --release` | Passed |
| `clip controller run` | Started, registered a tray item with the StatusNotifierWatcher, refused a second instance |
| `dist/install.sh` | Installs to `~/.local` without root |

Test breakdown:

- 14 unit tests: argument parsing, stable clip ids, contract reply handling, storage promotion
  that never replaces an existing file, viewport-bounded waveform bars, PCM mixing, WAV parsing.
- 4 integration tests (`tests/workflow.rs`) against real FFmpeg files: native prepare, decode,
  seek, mix with the requested gain ratio within 0.04, muted export is silent, export
  cancellation leaves the original intact, a delayed source keeps its leading silence, and the
  original recording is byte-for-byte unchanged.
- 3 delete-command tests (`tests/delete.rs`): a delete removes exactly that clip and its
  sidecar, an unknown id is reported as an error that names the id, and the library paths stay
  inside the root.
- 1 native window test (`tests/app.rs`): the real window opens a clip, renders a frame, the
  muted audio clock advances, seeking re-renders, the export completes through the interface,
  and the recorder survives the editor closing.
- 1 real-machine capture test (`tests/capture.rs`): a short silent GSR capture, two saves, the
  editor opened in a separate process, the recorder still running afterwards, the socket
  released on stop.

The window and capture tests skip themselves when there is no graphical session or capture
target. No test plays an audible tone, needs a password, or needs administrator rights.

## Findings

- The export mix is exact: a requested `-6 dB` produced a measured ratio of `0.501` against
  the expected `0.501`.
- A delayed audio source keeps its offset through extraction and export, so the lanes stay
  aligned with the picture.
- The single-instance flock works: a second controller refuses to start.
- The tray registers with the system watcher; the shortcut needs the portal dialog, so it is
  only requested when the user asks for it in the interface.

## Not verified

- Windows capture and libobs. Deferred by the user.
- The global shortcut in a real desktop session (it needs a user-visible permission dialog).
- The delete dialog's **OK** path is code-audited but not click-verified: there is no input
  injection on Wayland, so the smoke checks the dialog rendering and the cancel
  (`close_dialog`) path; the `DeleteClip` round trip itself is covered by
  `tests/delete.rs` against the live socket.
- Packaging into a distributable AppImage or deb; `dist/install.sh` is user-local only.
- Long-run memory, drift and game frame-time measurements.
- The packaged-app behaviour the plan requires: portals, permissions, codec and file access
  inside a sandbox.

## Remaining known gaps

- The editor supports recordings up to one hour; longer clips are refused with a message.
- The peak resolution is reduced for long recordings to keep the waveform bounded.
- The picture is decoded on demand rather than streamed ahead of the clock.
- The status bar reports an estimated available history; the saved duration is measured.
- The Windows libobs adapter is a scaffold behind the engine contract (`plan/windows-libobs.md`);
  nothing runs on Windows and no support is claimed.

## Same-day slice — Medal-style shell

- **Custom titlebar (client-side decorations).** The window opens with
  `WindowOptions { window_decorations: Some(WindowDecorations::Client) }`, so there is no
  system titlebar anymore. The interface draws its own (`src/ui/titlebar.rs`): status dot and
  heading on the left ("Waiting for game" / game name or `Desktop`, "Recordings", "Editor"),
  the recorder chips (Replay min, ~s available, save shortcut or `No save shortcut`) in the
  Recording view only, the transport («Start recording» / «Save replay» + «Stop») before the
  window controls, and the three window buttons (minimize, zoom, close) with Lucide
  `Minus`/`Square`/`X` icons. Dragging starts a compositor move from the identity block and
  the empty stretch only — never from the buttons, so a click on a button cannot move the
  window. The page-level top bar that used to carry the heading/chips/transport was removed;
  the recorder page is the settings panel only, the editor keeps its own toolbar in-page.
  Proofs: `/tmp/opencode/titlebar-rec-crop.png` (Recording view), `/tmp/opencode/titlebar-editor-crop.png`.
- **Icon-only navigation rail.** The `Sidebar` is now `SidebarCollapsible::Icon` and collapsed
  at 48 px, like Medal's rail: clapperboard logo on top, monitor-play and folder for the two
  views, power to quit at the bottom, active item pill included. Three Lucide icons that sit
  outside the kit's default set (`Clapperboard`, `MonitorPlay`, `Power`) are embedded in
  `src/ui/assets.rs` through `icon_assets!` and served by an `AppAssets` source that falls
  back to the kit's built-ins.
- **"Waiting for game" state.** The recorder heading is "Waiting for game" until the recorder
  runs; while it runs the heading and the status bar name what is being captured — the game
  from the name field, otherwise `Desktop`. The name field placeholder and its hint now say
  this in one line: *"Clips are filed under this game. Leave it empty to record the
  desktop."* The no-name fallback folder is `Desktop` (`UNKNOWN_GAME`), replacing
  "Unknown Game" everywhere including tests.
- **The game name input was broken and is fixed.** It was rebuilt every frame and its text
  never reached `game_name`, so filed clips always used the fallback. It is now created once,
  the subscription on `InputEvent::Change` mirrors the trimmed value into `game_name`, and a
  smoke stage proves the round trip by typing into the real input through `replace_all` and
  asserting the field. Verified live: "stage1 game name synced".
- **Pixel proofs (screenshots).** The rail, "Waiting for game" recorder view, the gallery
  delete `AlertDialog` (`Delete "Hollow Knight"?` with Cancel and a red Delete button over
  the fixture entry), the green "Export ready" toast over the editor with its export path,
  and the connection-error banner were all captured from the real window. Capturing races
  the user's desktop; KWin scripting (pin the window on all desktops, keep above, then
  screenshot and crop at 2428,143) made the shots reproducible.
- **Smoke harness split.** `--smoke` is a boolean flag now. Two flows: `--smoke --open <id>`
  (editor: frame, muted audio clock, seek, export, toast held ~120 ticks for the screenshot)
  and plain `--smoke` (recorder: plants an FFmpeg fixture under `Hollow Knight/`, syncs the
  name input, lists it in the gallery, opens and closes the delete dialog without deleting).
  Both print `CLIP_SMOKE_OK …`; window-needing steps run from a `smoke_render` hook because
  ticks have no window access.

## Midday slice — notifications and deletion

- **In-app save notifications.** The component plugin notification layer shows
  NVIDIA-Share style toasts in the top right: a save reports the captured seconds and the
  file name, an export reports its duration, a delete is confirmed, a recorder failure waits
  for the user to dismiss it and a lost audio source is announced with the device named.
  Nothing is handed to a system notification service, so a confirmation never implies the
  recording left the machine; the `notify-send` path the tray used has no UI role anymore.
- **Explicit deletion.** The contract gained `DeleteClip { clip_id }` and the reply
  `Deleted { clip_id }`. The gallery deletes through a GPUI Kit `AlertDialog` that names the
  recording, and only a clip resolved through its id inside the library root can be removed.
  Automatic deletion is still forbidden: nothing deletes a saved clip on its own.
- **Per-game filing without a game database.** The recorder view has a name field that is
  sent with `CaptureSettings.game_name`; the engine files the clip under that name. Without
  a name the fallback folder is used. Best-effort, not a requirement.
- **Window state in the title.** The window title switches to "Clip — recording" only when the
  recorder transitions, so it never repaints the title per frame.
- **Engine contract split.** `src/core/engine/` holds the `Recorder` contract; GSR moved
  behind it unchanged and `engine/libobs.rs` is the Windows port behind `#[cfg(windows)]`,
  with `scripts/windows/` helpers and the validation gate written down in the plan. The
  engine thread keeps the platform-independent responsibilities: validation of the saved file
  against the demanded stream layout, filing, and promotion.

No Git operation, no system package change and no permission change was made in this slice.

## Slice B — auto-detection and the approved feature backlog (2026-10-23)

- **Game auto-detection, no game-name input.** The interface never asks for a game
  name. `src/core/detect.rs` owns the word: a KWin scripting query (class + caption of the
  focused window) with a zbus service on the private runtime dir as the fast path, plus a
  `/proc` fallback scan that names the game from `steamapps/common/` markers while ignoring
  proton, steam, wine, runtime and dxvk folder names, skipping the app's own pid and
  backing off 5 seconds after a miss. Steam `steam_app_*` classes resolve by their caption;
  browser and tool classes never rename a session; `snapshot()` composes the compositor
  reply with the `/proc` scan. The controller stamps `detected_game` on
  `Stopped`/`Failed` state, and `StartCapture`/`SaveClip` refresh the session's game from
  the snapshot, so a replay buffer saved through the global shortcut lands under the game
  that is actually focused. Seven unit tests cover the classifier and the scan.
- **Titlebar quick controls.** The passive chips became interactive: target, quality and
  replay length are dropdown menus (GPUI Kit `Button::dropdown_menu` → `PopupMenu` with
  checked rows, icon-coded by capture kind; Monitor / AppWindow / MonitorDot), applied for
  the next session and persisted immediately. The save control is a split `DropdownButton`:
  full buffer, last 30 s or last 60 s.
- **Queries that need no new filter axes.** The clips page gained exactly one new filter —
  dates (All / Today / Last 7 days / Last 30 days, local midnight computed via
  `localtime_r`) — next to the existing search, game and sort dropdowns.
- **Favorites.** `ClipSummary.favorite` rides the scan; a star toggle on every tile
  (optimistic flip, `SetFavorite` → fresh `Reply::Clips`), kept in `favorites.json` under
  the config dir; deleting a clip un-stars it.
- **Automatic cleanup and the storage meter.** `keep_gb` in `settings.json` (0 keeps
  everything; 1/2/5/10 GB choices as pills). After every successful save the controller
  trims the oldest, unstarred clips down to the budget (`Library::trim_to`, unit tested
  with favorites exempt); a Library page meter row shows used/free bytes
  (`disk_usage()` + `statvfs`), refreshed by a button, metered through `Reply::Library`.
- **Hover scrubber.** The controller caches three stills per clip (25/50/75 %) in the
  runtime dir (`ClipShots` → `Reply::Shots`); hovering a tile cycles cover + stills at
  ~0.6 s steps, fetched once per clip thanks to the request de-duplication.
- **Cover picker.** `SetCover { clip_id, seconds }` from the editor's playhead writes a
  fresh stamp-named `cover-<id>-<stamp>.png` next to the recording (stale covers of the
  same clip removed, caches busted), served in place of the generated thumbnail.
- **Auto-record watcher.** A controller thread (skipped under `CLIP_TEST_MODE`) reads
  `auto_record` every 2 s: a session starts when a game shows up (only if a target was
  chosen and the portal session can be restored), it is saved in full and stopped when the
  game stays gone for four polls (~8 s), and manual sessions suppress auto-start until
  their game ends. Alt-tabs never stop a recording early.
- **Montage export.** Multi-select on the clips grid (`Select` → checkboxes → `Export
  montage (n)`); `editor::montage()` validates identical shape (dimensions, audio-track
  count and stream indexes), stitches through the concat demuxer **with `-map 0`** (the
  default stream selection silently drops the second audio track — found by the workflow
  test), re-encodes with progress/cancel, validates the result against the summed
  duration and files it in the first clip's game folder. Mismatched shapes are refused
  and originals stay whole (both tested live).
- **Ducking preset.** `EditModel.duck_under_mic` + `duck_stream_index`; the mic track is
  identified from the recorded source kinds (`PreparedTrack.source_kind`, filled from
  capabilities + sidecar source ids). The export filter splits the mic (`asplit`), mixes
  the game tracks, presses them with `sidechaincompress` keyed by the mic and re-mixes;
  the preset shows only when a mic track exists next to others and exports a validated
  single-track file (live workflow test).
- **`--open <clip id | file name>` works as documented.** The flag is resolved against
  the first library listing (by id, file name or path suffix) and opens the editor; it is
  also the editor smoke bootstrap. The previous raw bootstrap that sent an unresolved id
  was removed.

### Verification (Slice B gates)

| Command | Result |
| --- | --- |
| `cargo fmt --all` | Applied, clean |
| `cargo clippy --all-targets --all-features --locked -- -D warnings` | Passed (fixed: boxed `Event::StateChanged`, removed `u64::from` round trips, `unwrap_or_default`, `Copy` clones) |
| `CLIP_CAPTURE_TARGET=DP-2 cargo test --locked -- --test-threads=1` | 35 passed, 0 failed (7 result blocks; adds detect ×7, trim/cover/cleanup ×2, montage ×2, ducking ×1) |
| `--smoke` (clips flow) | `CLIP_SMOKE_OK clips page listed the planted clip, delete confirmation dialog rendered and dismissed` |
| `--smoke --open smoke-clip.mp4` (editor flow) | `CLIP_SMOKE_OK native frame rendered, muted audio clock advanced, seek rendered, UI export completed` |
| `cargo build --release --locked` | Passed |

No Git operation, no system package change and no permission change was made in this
slice; the smoke runs used private `0700` runtime and library dirs under
`/tmp/opencode/uitest-{rt,lib}`.

## Kit adoption sweep and hardening (2026-10-23)

**One UI kept**: gpui-kit only. The rejected directions stayed rejected: no gpui-shel plugin
layer, no second UI crate, no workspace split — the user re-approved single-crate on this day.
The whole kit family already in `Cargo.lock` covers the need (umbrella `gpui-kit 0.8.0`,
`gpui-component` components, `gpui-base` primitives, `gpui-kit-assets` with the full
generated Lucide catalog, `gpui-pre-*` engine fork); nothing new was added.

### What changed in the interface

| Custom thing removed | Kit thing that took over |
| --- | --- |
| Hand-styled `chip()` pill in the titlebar | Kit `Tag::secondary()` and `Kbd::new(Keystroke)` |
| Hand-styled `key_cap()` keycap in Settings | Kit `Kbd` (fallback still `Tag` for a trigger shape the portal invents that the parser does not read) |
| `Label "Preparing clip…"` editor placeholder | Kit `Spinner::new().small()` + muted label, centered |
| Plain labels while the first listing loads | Kit `Skeleton` gallery — 16:9 tile-shaped screens with two hint lines, shown only while `clips` is pending **and** the library is empty, so refreshes never flip the grid into skeletons |
| Silent status bar while requests fly | Kit `Spinner` beside the status text when `pending` is non-empty (`StatusBar::left` takes any element) |
| Undo/Redo/Play without key hints | Kit `Kbd` inside the buttons (`Ctrl+Z`, `Ctrl+Y`, `Space`) matching the window's real key handling |

`src/ui/keys.rs` is the bridge between the portal's GTK accelerator dialect
(`<Control>F8`, `<Primary><Shift>space`) and GPUI's `Keystroke` — data conversion, not
custom drawing, because the kit doesn't speak the desktop portal. Three unit tests cover
canonical forms, the loose `Control+F8` shape, and the unfriendly ones that fall back to a
`Tag` of the raw trigger.

### The nav rail restyle

The rail built itself correctly but misaligned pieces read as broken: the kit's
`SidebarHeader`/`SidebarFooter` grids lay a single child out against the leading edge
(`justify_between`), so the clapperboard logo and the quit button sat left-aligned while
the collapsed menu icons center on the rail's 24 px spine. Fixes, all inside the kit's
conventions:

- The header and footer actions are kit `Button`s with `.w_full()`, so their glyphs land
  on the same center line as the menu icons.
- Both are `.ghost()`: the kit header glows on hover for *any* content, so the glow only
  renders on a button that actually navigates — the logo is "home" ('Clips').
- The main panel's scroll area id is renamed `main-content`: it used to collide with the
  Sidebar's internal `content` id, which makes any element-id lookup ambiguous.
- **New layout test** `the_icon_rail_keeps_its_lane_beside_the_main_panel`: through
  resolved element bounds it asserts the rail stays in the kit's 48 px collapsed lane,
  the panel starts after the rail, both columns share a top edge, the rail reaches the
  window bottom, and the panel reaches the window edge — the invariants the screenshots
  used to eyeball, now enforced headlessly (screenshots are not usable while the user's
  fullscreen session owns the display).

### Controller hardening — media jobs that wait instead of erroring

Evidence first: one integration-suite run failed with `CLIP_SMOKE_FAIL Media busy` at
1.2 s, and three identical reruns plus the manual smoke passed immediately after — a
timing race, not a logic change. The mechanism: the controller serves each socket
connection on its own thread (bounded to 16), so two media commands can overlap; every
media handler answered a busy media slot with an instant error. A real user hits this too:
hovering a tile starts its `ClipShots` fetch and clicking it starts `OpenClip` — the
normal hover-then-click motion.

Fix in `src/core/controller/mod.rs`: `wait_for_media_slot(lock, wait, give_up)` polls the
media `Mutex` briefly (20 ms cadence) and only gives up after a window of `MEDIA_WAIT`
(3 s) with the same per-command message it used before (delete keeps its "wait before
deleting", `Media busy` for thumbnail/shots/cover, 10 s for shutdown as before). Unit
tested two ways: a held slot is waited out and refused late; a free slot is granted
quickly. Smoke and suite reruns below.

### Verification (this day's gates)

| Command | Result |
| --- | --- |
| `cargo fmt --all` | Applied, clean |
| `cargo clippy --all-targets --all-features --locked -- -D warnings` | Passed |
| `CLIP_CAPTURE_TARGET=DP-2 cargo test --locked -- --test-threads=1` | 46 passed, 0 failed (7 result blocks: 34 lib, 7 workflow, 3 delete, 1 native window, 1 real capture) |
| `cargo build --release --locked` | Passed |
| `--smoke` release binary, `/tmp/opencode/uitest-{rt,lib}` | exit 0 — `CLIP_SMOKE_OK clips page listed the planted clip, delete confirmation dialog rendered and dismissed` |
| `--smoke --open` release binary, same dirs | exit 0 — `CLIP_SMOKE_OK native frame rendered, muted audio clock advanced, seek rendered, UI export completed` |
| `PREFIX=/tmp/opencode/install-prefix ./dist/install.sh` | Installed to `/tmp/opencode/install-prefix/bin/clip`, no root |
| Packaged `--smoke`, `/tmp/opencode/pk-{rt,lib}` | exit 0 — same clips-flow `CLIP_SMOKE_OK` |
| Packaged `--smoke --open`, same dirs | exit 0 — same editor-flow `CLIP_SMOKE_OK` |

Lib-test breakdown for the 34: the earlier 32 plus 2 controller media-slot tests; the day
started at 31 and gained 1 rail layout test between those counts. The native window test
ran in full (8.5 s), the capture suite ran against `CLIP_CAPTURE_TARGET=DP-2` in full
(10.7 s) — neither skipped.

No Git operation, no system package change and no permission change was made in this
slice. Heavy commands ran under `nice -n 12` because the user's fullscreen game session
owns the display; no compositor screenshot was taken.

## Six-track follow-up (2026-10-25)

The Linux capability's tested audio-source limit increased from three to six. A new real-machine
test (`tests/audio_tracks.rs`) captures six explicit endpoints simultaneously, verifies labels
and source identity/order through metadata, library listing and editor preparation, then exports
a cleanly decoded stereo mix without changing the original. Exact settings, endpoint names,
output and measurement caveats are in
[f0.1-linux-gsr.md](f0.1-linux-gsr.md#six-track-extension-2026-10-25).

No interface rewrite or export contract change was needed: Settings already takes the limit
from capabilities; exports deliberately produce one mixed stereo track while recordings keep
the separate source streams. The installed release binary's capability reply confirmed
`max_audio_tracks: 6`.

### Verification

| Command | Result |
| --- | --- |
| `nice -n 12 cargo fmt --all` | Applied |
| `nice -n 12 cargo clippy --all-targets --all-features --locked -- -D warnings` | Passed |
| `TMPDIR=/tmp/opencode CLIP_CAPTURE_TARGET=DP-2 nice -n 12 cargo test --locked -- --test-threads=1 --nocapture` | 47 passed, 0 failed: 34 lib, 1 native window, 1 six-source capture, 1 lifecycle capture, 3 delete, 7 workflow |
| `nice -n 12 cargo build --release --locked` | Passed |
| Release `--smoke` | exit 0; clips-flow `CLIP_SMOKE_OK` |
| Release `--smoke --open smoke-clip.mp4` | exit 0; editor-flow `CLIP_SMOKE_OK` |
| `PREFIX=/tmp/opencode/install-prefix nice -n 12 ./dist/install.sh` | Installed without root |
| Installed `--smoke` | exit 0; clips-flow `CLIP_SMOKE_OK` |
| Installed `--smoke --open smoke-clip.mp4` | exit 0; editor-flow `CLIP_SMOKE_OK` |

The native window (10.95 s), six-source (6.93 s), and lifecycle-capture (10.72 s) suites all ran;
none skipped. The six-source suite reported
`AUDIO_TRACKS_OK sources=6 captured=6 prepared=6 export_audio=1 export_duration=2.000s`.

Smoke reproduction (run the gallery first, since it plants `smoke-clip.mp4`):

```bash
CLIP_LIBRARY=/tmp/opencode/uitest-lib \
CLIP_RUNTIME_DIR=/tmp/opencode/uitest-rt \
CLIP_CONFIG_DIR=/tmp/opencode/uitest-rt/config CLIP_TEST_MODE=1 \
  nice -n 12 timeout 150 target/release/clip --smoke

CLIP_LIBRARY=/tmp/opencode/uitest-lib \
CLIP_RUNTIME_DIR=/tmp/opencode/uitest-rt \
CLIP_CONFIG_DIR=/tmp/opencode/uitest-rt/config CLIP_TEST_MODE=1 \
  nice -n 12 timeout 220 target/release/clip --smoke --open smoke-clip.mp4
```

The installed runs used the same commands with `/tmp/opencode/install-prefix/bin/clip` and
`/tmp/opencode/pk-{rt,lib}`. Between runs the owned controller received a contract-version-2
`shutdown` command through its test runtime socket; no broad process kill was used.

Successful output in both binary variants:

```text
CLIP_SMOKE_OK clips page listed the planted clip, delete confirmation dialog rendered and dismissed
CLIP_SMOKE_OK native frame rendered, muted audio clock advanced, seek rendered, UI export completed
```

Earlier editor-smoke attempts hit a filename mismatch and, after temporary fixtures disappeared,
an empty library. Re-running the gallery planted the fixture; the full-filename editor flows
then passed. Exit 0 alone is not the smoke gate: the harness also requires `CLIP_SMOKE_OK`,
with no `CLIP_SMOKE_FAIL`.

No Git repository was initialized. Release and installed executables have identical SHA-256:

```text
94dbef516e277652f1e336e7ee153bb550f6efce456b2d553c496bb334d6dab3
```

Six-track long-run memory/drift, independent signal isolation, installed six-source capture,
sandbox portals/shortcuts, Windows and wider hardware remain unverified. The existing 2 GiB
preflight estimate remains in place, not an engine memory-cap claim. No system packages,
existing permissions, or dependencies were changed; no screenshots or audible tones were used.

## Application audio and desktop hardening (2026-10-25)

The user-approved next slice adds application sources, replaces the hard Linux six-source cap
with informational validation evidence plus resource checks, adds an optional first playback mix,
and hardens diagnostics/install/shortcut handling. Source details and preliminary runs are in
[audio-routing-hardening.md](audio-routing-hardening.md).

**Final gates are deliberately pending:** the user stopped further compile/test runs during the
full-suite attempt. Earlier targeted audio, waveform/export/montage, UI-interaction and installer
runs passed, but the historical release/package gates above do not validate this newer source.
No new release or installed build, real shortcut-permission flow or Windows validation is claimed.
