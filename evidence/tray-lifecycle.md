# Shared tray controls and whole-app lifecycle — 2026-10-25

**Verification resumed on 2026-10-26 with the user's approval.** Formatting, strict all-target
linting, 72 isolated non-capture tests and the locked Linux release build passed. Real-session
capture/GUI/installed smoke checks and the limitations below are still outstanding. Historical
green results are not being carried forward to those untested paths.

## Agreed behavior represented in source

- Existing window controls remain. The native tray additionally offers recorder/game status,
  Start/Stop, full replay and 30/60-second saves, target/quality/replay choices, automatic
  recording, Open Clip, Clips…, Settings… and **Quit Clip**.
- Window X exits only the UI. Recording, shortcut and controller-owned jobs continue.
- Quit marks the controller as quitting before draining work. New capture/media work is refused;
  accepted saves are allowed to finalize before capture is stopped. Export/preparation/probe/
  thumbnail helpers observe cancellation and are killed/reaped by their exact owned handles.
  Shutdown waits for the UI and recording/media work instead of abandoning a busy recorder.
  It releases shortcut/tray/notification/detection workers and unloads its KWin detection script.
  It does not delete saved clips, silently save the buffer, install anything or signal by name.
- A private bounded UI endpoint plus process-held lock forwards repeated launches, settings and
  notification opens to one window. Shutdown tracks tray-launched children even before their
  UI endpoint is ready. A launch that encounters a quitting controller does not restart it.
- Shared settings use field-wise merge transactions under a process-shared lock. The UI polls
  changes with a local revision guard; a stale window does not undo an unrelated tray change.
  UI/tray start, controller resume and auto-record now consult the same current defaults.
  `capture.json` is a migration fallback only when shared defaults are absent. Recording options
  are disabled while capture runs and never silently restart the buffer.
- The controller owns native freedesktop notifications: background/recording-specific titles,
  save/export completion after actual success, and background failures. The approved tray body is
  exactly **“You can use the tray icon to save a replay, stop recording, or quit Clip.”**
  Missing-tray and missing-notification-action cases explain the fallback honestly. Notifications
  request no sound, replace previous messages by family and suppress duplicate close/error spam.
- Editor autosaves are joined before the final close-time edit write, preventing an older
  in-flight snapshot overwriting the newest edits. Cancelled thumbnails use staging files and
  a cancelled cover change retains the previous cover.

## Regression coverage exercised

- `core/ui_instance.rs`: repeat-open forwarding, distinct quit messages and releasing the owner.
- `core/settings.rs`: stale snapshots, field merges, intact damaged settings, private isolated
  transactions and no extra audio/game selection in defaults.
- `core/desktop/notifications.rs`: exact approved copy, recording/idle title distinction,
  duplicate suppression and honest missing-tray copy.
- `core/desktop/tray.rs`: Start/full-quit presence and unavailable-save state.
- `tests/lifecycle.rs`: protocol-speaking fake recorder/exporter/window fixtures for window-close
  survival, whole-app quit during capture/export, and a pending save finishing before quit.
  A third test runs the production tray/notification adapters against private D-Bus watcher and
  notification fixtures. It exercises real D-Bus tray Start, rejects a forged recording-option
  change without replacing capture, verifies the exact background title/body and suppressed-sound
  hint, forwards a notification action to one existing window endpoint, mirrors the automatic-
  recording preference, and invokes tray Quit during capture plus export. The window endpoint and
  capture/export helpers are fixtures; this is **not** real GSR, GPUI window focus or the user's
  desktop notification renderer. Runtime/config/library/cache/state are isolated.

At the original 2026-10-25 pause only formatting had run. Before implementation the existing
version-2 controller (PID 207568) accepted its own
version-2 shutdown command; it and both discovered owned children were confirmed closed.

## Fresh verification — 2026-10-26

Heavy commands used `nice -n 12` and Cargo build parallelism was limited to two jobs. The selected
test batch used `CLIP_TEST_MODE=1`, private `CLIP_RUNTIME_DIR`, `CLIP_CONFIG_DIR`, `CLIP_LIBRARY`,
`XDG_STATE_HOME`, `XDG_CACHE_HOME` and `TMPDIR`. The native adapter fixture deliberately removes test
mode **only for its own controller child**, on a private D-Bus bus with no service directories,
fake capture/media executables, auto-record disabled and resume off. It cannot activate the user's
portal/KWin services or display native tray icons/notifications in their session.

| Check | Fresh result |
| --- | --- |
| `cargo fmt --all -- --check` | Passed |
| `cargo clippy --all-targets --all-features --locked -j 2 -- -D warnings` | Passed |
| Selected serial test batch below | **72 passed, 0 failed, 0 ignored** |
| `cargo test --doc --locked -j 2` | Passed; 0 doctests |
| `cargo build --release --locked -j 2` | Passed |
| `target/release/clip --version` | `Clip 0.1.0 (contract 3)` |

Test selection (not the whole hardware/GUI suite):

```text
cargo test --locked -j 2 --lib --bins \
  --test lifecycle --test workflow --test delete --test diagnostics --test install \
  -- --test-threads=1 --nocapture
```

Counts: 55 library/unit/headless GPUI tests, 3 deletion tests, 1 diagnostic privacy test,
2 installer fixtures, 3 lifecycle/private-desktop tests and 8 real-FFmpeg silent media workflows.
The main binary has no unit tests. The final selected-batch log is
`/tmp/opencode/clip-verified-0g99t_a7/test.log`.

Release binary: `target/release/clip`.
SHA-256: `1f972c4adc75387f72017a4da766ca9a54fc25de7122522604c11fcab80e71da`.
This is a build identity, not an installed-smoke or packaging claim.

The first compile exposed a non-exhaustive `CaptureSettings` construction in the new external
test fixture; it now starts from `Default` and sets the intended field. The new D-Bus fixture also
switched from the empty-ID `GetGroupProperties` shortcut to canonical `GetLayout` protocol IDs
after ksni invalidated IDs on a layout rebuild. Only explicit pre-dispatch stale-ID rejections
are retried, never ambiguous timeouts that could duplicate an action. Those fixture failures were
followed by a fresh passing 72-test batch. No application version guard was removed or hidden.

No real capture, visible GUI, audible playback, desktop permission prompt, compositor screenshot,
package installation, normal-app restart or Git operation was performed by this verification run.

## Outstanding limitations and verification

1. Run real release and installed smoke flows, native-window/capture/audio-track integration and
   real-session shortcut/notification/file-picker checks when desktop interaction is convenient.
   The selected batch deliberately excluded `tests/app.rs`, `tests/capture.rs` and `tests/audio_tracks.rs`.
2. Exercise real-session tray Start/Stop/save/options, two-way preference synchronization, duplicate
   launches, close versus quit during recording/save/export, no-tray fallback and notification
   click/dismiss/service-restart behavior. The private D-Bus fixture is not a blanket desktop pass.
3. **Existing-window focus on Wayland is incomplete:** the source requests GPUI native activation,
   but this GPUI release does not expose consuming the external activation token for an already-
   open window. A compositor may only indicate attention instead of raising/focusing it. Tray
   and notification tokens are forwarded for a newly spawned window. Validate the target desktop
   and address the existing-window token seam before claiming reliable restore/focus support.
4. Older-recorder protocol negotiation, a previous-version adapter and safe idle/update flows
   remain proposals, not implemented behavior. Exact-version safeguards remain; no active old
   recorder is automatically killed and **“version conflicts can never happen” is not claimed**.
5. This is still the single Rust/GPUI Kit application with no new runtime dependency or UI
   framework. Windows implementation and validation remain deferred.
