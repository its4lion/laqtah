# Windows libobs adapter — status and validation plan (superseded)

> **Superseded.** The libobs direction was abandoned before implementation. The Windows path is
> now WGC + WASAPI + bundled FFmpeg; see [windows.md](windows.md). Keep this document as history
> only; it is not a build or validation instruction, and the files it names no longer exist.

Status: **scaffolded, not validated**. This machine builds Linux only, and the plan forbids
claiming Windows support from a Linux build. Nothing in this document is proof of support.

## What exists today

- `crates/laqtah-engine/src/engine/mod.rs` — the `Recorder` contract (`start`, `sources`, `save`, `stop`,
  `is_running`, `lost_source`). This is the whole surface the controller uses.
- `crates/laqtah-engine/src/engine/gsr.rs` — the Linux implementation behind the same contract. The Linux
  behaviour is unchanged (verified by the full test gate on Linux).
- `crates/laqtah-engine/src/engine/libobs.rs` — the Windows implementation behind the same contract. Every
  entry point fails with an explicit "scaffolded only" message until the work below lands and
  runs on Windows.
- `scripts/windows/build.ps1` and `scripts/windows/test.ps1` — helpers for the first Windows
  session. They do not run on this machine.

## The module set to host

From upstream `obs-studio` (embedded libobs, no OBS interface):

| Component | Why |
| --- | --- |
| `libobs/` core (platform glue `win-*`) | Context, graphics, audio backend |
| `plugins/win-wasapi` | Per-endpoint WASAPI capture/source, one track per selected device |
| `plugins/win-capture` (+ `d3d11`/`game-capture`) | Monitor/window/game capture sources |
| `plugins/win-dshow` | Camera-level device enumeration if needed |
| `plugins/obs-ffmpeg` + `libobs/obs-encoder` | x264/FFmpeg encoder plumbing, NVENC optional |
| `libobs/obs-outputs` + `obs-ffmpeg-mux` | Replay buffer output that flushes to a file |

The exact minimum is confirmed only by compiling; the first Windows session trims this list to
what links without the OBS interface.

## Validation gate (F0.2, on Windows)

1. `scripts/windows/build.ps1` builds the package with the vendored modules.
2. `scripts/windows/test.ps1` runs `cargo fmt --check`, `cargo clippy -D warnings`, and the
   full `cargo test` gate on Windows; the engine tests that are Linux-specific must report
   their skip reason instead of failing.
3. Evidence to collect, mirroring `evidence/f0.1-linux-gsr.md`:
   - a `5 min` buffer start against a real display, with the state rising filling → ready;
   - a save under load producing a playable multitrack file, sidecar written, original intact;
   - one source lost mid-capture → failed status with the device named, no substitution;
   - FFmpeg probe of the saved file: one video stream, one audio track per selected source;
   - export of a trimmed, re-gained mix.
4. Only after that: update the status line in `plan/README.md` and the Next steps in
   `plan/delivery.md` to reflect measured support, not planned support.

## Contract reminders carried into the Windows work

- Audio endpoints are captured as loopback/what-you-hear sources, not microphone inputs.
- The engine never names a substitute device; a lost source stops the capture and reports it.
- A save is only claimed when the engine confirms the file was written.
- The controller validates the saved file's stream layout after every save.
