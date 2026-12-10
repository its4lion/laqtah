# Delivery plan

No implementation or parallel workers are started by this document. Planning is done by the
main agent only. Application code now lives in one root Rust package with modules; Git
initialization still requires user approval. Windows validation is deferred by the user.

Work in small vertical slices. Do not polish a gallery before the real capture, packaging, and
playback risks are understood. Each milestone ends with evidence, not a feature checkbox alone.

## M0 — Feasibility and decisions

Goal: prove the selected engines and the native media pipeline can support the actual product,
before committing to a complete application structure.

| Package | Work | Required evidence |
| --- | --- | --- |
| F0.1 — Linux capture | Run GSR through a private control socket on CachyOS/KDE/NVIDIA; select a video target and several real/virtual audio sources | Configurable replay, completed save replies, correct source tracks, no manual privileged setup hidden in the proposed user flow |
| F0.2 — Windows capture | WGC video, WASAPI loopback/microphone/process audio, bundled FFmpeg encode and our own replay ring; generic device selection, track routing, replay save | Tests on available Windows 10/11 machines; real hardware encoding; playable multitrack file; no OBS or developer-tool installation required for the user |
| F0.3 — Quick-editor media slice | Decode actual recordings natively, expose separate tracks, apply unequal gains/mutes, seek repeatedly, export the mix | **Done on Linux:** preview/export agreement, preserved offsets and real waveform peaks are verified; drift and long-run memory are not |
| F0.4 — Installation and lifecycle | Test intended package integration plus an independent background controller/on-demand UI | Capture survives UI exit/crash; UI resources release; portal/shortcut/codec/runtime behavior documented in a real package |

Also establish:

- Exact test hardware/OS/driver/runtime matrix and pinned dependency versions.
- H.264/AAC SDR compatibility profile and a measured initial 1080p30 bitrate preset.
- The track-capacity policy and five-minute replay memory budget.
- Primary Linux alpha package and minimum supported Windows build.
- Dependency/license inventory and what must be resolved before redistribution.
- Concrete performance thresholds from baseline measurements; do not invent a 30–50 MB total-RAM claim.

### M0 exit gate

All core paths must have reproducible evidence on the initial supported Linux and Windows setups.
Record failures and proposed changes before proceeding. A browser demo, a unit test, or a development
run outside the package is not proof of a working installed app.

If an engine fails a core requirement, evaluate a bounded alternative explicitly. Do not quietly add
a Linux libobs backend, a second Windows engine, or a different UI toolkit.

## M1 — Minimal foundation and contracts

Goal: build only the shared structure the validated paths need.

- Choose application IDs and a working product name; a final brand can still wait.
- Establish the Rust build, the Rune interface and the Rust background-controller boundary.
- Define versioned recording commands/events, capability reporting, source IDs, clip metadata,
  and the edit/export model before independent feature work.
- Establish private IPC, single-instance ownership, settings persistence, and managed sidecar/cache locations.
- Add formatting, type checks, unit tests, and platform-aware CI/build entry points.
- Define a coordinator-owned policy for shared manifests, lockfiles, schemas, generated bindings,
  dependency versions, and packaging configuration.

Git initialization and any future worktrees/branches belong to implementation setup with user
authorization; they are not performed as part of this documentation task.

Exit: both platform adapters can implement the same small contract without pretending their
capabilities or device identifiers are identical.

## M2 — Reliable background capture

Goal: save correctly from the tray/shortcut without requiring the editor.

| Package | Ownership boundary | Dependencies |
| --- | --- | --- |
| R2.1 — Linux GSR adapter | GSR supervision, private socket, discovery, source mapping, completion/error translation. **Done on Linux**, now behind the `Recorder` contract in `crates/laqtah-engine/src/engine/` | M0 Linux gate + M1 contracts |
| R2.2 — Windows WGC adapter | WGC/WASAPI lifetime, FFmpeg supervision, encoded-fragment replay ring, save/remux, completion/error translation. Implemented in source behind the same contract (`crates/laqtah-engine/src/engine/wgc/`, `#[cfg(windows)]`); see [windows.md](windows.md) — type-checked only, not validated, no support claimed | M0 Windows gate + M1 contracts |
| R2.3 — Controller integration | Shared state machine, shortcut ownership, buffer/config transitions, settings, notifications, single instance | R2.1/R2.2 events; shared contract owned centrally |
| R2.4 — Clip finalization | IDs, track metadata, safe file organization, best-effort game tags, rebuildable index | Save results and approved data contract |

Exit:

- Five-minute configuration works, shorter history is reported honestly, and memory remains bounded.
- Repeated saves do not stop capture or falsely report success.
- Source/hotkey changes persist; source loss, permission failure, and full-disk behavior are explicit.
- Quit releases owned native processes/resources; closing the UI does not quit the recorder.

## M3 — Focused in-app workflow

Goal: complete the product's one-clip workflow without becoming a general-purpose NLE.

| Package | Ownership boundary | Dependencies |
| --- | --- | --- |
| E3.1 — Media preparation/export | FFmpeg/ffprobe jobs, per-stream audio, peaks/thumbnails, progress/cancellation, safe output promotion | M0 playback gate + M1 edit/export contract |
| E3.2 — Quick editor | Native picture decoding, clocked audio mixing in Rust, waveform lanes, trim, gain/mute, undo/redo, edit persistence | E3.1 contract and real multitrack fixtures |
| E3.3 — Gallery/settings | Incremental clip list, preview entry, source/shortcut controls, status/error presentation, manual cleanup | Controller/metadata contracts and approved shared UI primitives |

Implementation must keep video and all source audio aligned. Do not substitute a mixed recording
track for actual independent gain-adjustable preview.

Exit: an actual replay can be opened, trimmed, balanced, exported, and played elsewhere while
the original and its separate tracks remain intact. **Met on Linux** by the native editor; the
Windows adapter is still missing.

## M4 — Packaged alpha and hardening

- Run the complete workflow from packaged installs on the initial supported configurations.
- Verify bundled native modules/runtimes/codecs, current-user IPC, permissions, filesystem scopes,
  paths containing Unicode/spaces, restart behavior, and resource release.
- Exercise long-running capture, device unplug/replug, output-device changes, suspend/resume,
  display changes, low disk space, save failures, and export cancellation.
- Measure background and editor-open/closed resource use and game frame-time impact.
- Publish an honest support matrix. Wider Linux compositor/GPU support remains a goal until verified.
- Resolve licensing, notices, source provision, and release provenance before public binary distribution.
- Package without required user commands or separate OBS/FFmpeg installation.
- Keep uploads, AI, effects, and Linux libobs out of this alpha.

Exit: the [validation checklist](validation.md) has recorded pass/fail/not-tested evidence rather
than blanket support claims.

### Shared window/tray lifecycle source slice (2026-10-25)

User-approved behavior keeps all window controls and adds a synchronized native tray, coordinated
whole-app Quit Laqtah and quiet background/save/error notifications. Source implementation and
regression fixtures are described in [tray-lifecycle.md](../evidence/tray-lifecycle.md). On
2026-10-26, after the user resumed testing, formatting, strict linting, 72 isolated non-capture tests
and the locked Linux release build passed. Private-D-Bus coverage invokes production tray and
notification callbacks without touching the user's desktop. This is not a full real-session or
installed milestone: existing-window Wayland focus-token handling, release/installed smokes and
the separate safe version-upgrade proposal remain outstanding.

### M4 progress record (2026-10-23)

Evidence collected so far (details and exact outputs in `evidence/native-application.md`):

- Both smoke flows (`--smoke`, `--smoke --open`) pass with the **release** binary and with the
  **packaged** binary from `packaging/linux/install.sh` (`CLIP_SMOKE_OK` ×4, private test dirs).
- The full automated gate set is green: fmt, clippy `-D warnings`, 46 tests including the native
  window flow and a real capture against `CLIP_CAPTURE_TARGET=DP-2`.
- A controller hardening landed from a reproduced race: media commands now wait (bounded) for
  the media slot instead of failing instantly when two media requests overlap.

Not yet collected for the M4 exit: the packaged portal/permission/shortcut dialogs on this
machine, long-run memory/frame-time measurements, suspend/display/device hotplug, clean-machine
install without a developer environment, Windows (deferred by the user), and the licensing/
release-provenance review. No pass is claimed for any of them.

### Six-track follow-up (2026-10-25)

- Raised the Linux **tested** audio-source limit from three to six after a real six-source
  capture passed metadata/label/order, library, editor waveform preparation, mixed-export
  decode and unchanged-original checks (`tests/audio_tracks.rs`). Existing Settings and
  controller validation consume the raised capability without a separate UI limit.
- Re-ran fmt, strict clippy, all 47 tests, the locked release build, and both release and
  prefix-installed smoke flows (`CLIP_SMOKE_OK` ×4). Installed IPC also reports a limit of six.
- This is short-run evidence on the reference Linux machine, not a six-track memory-soak,
  independently marked signal-isolation, installed-capture, wider-hardware or Windows claim.
  The 2 GiB preflight estimate remains; a new long-run memory measurement needs approval.

Evidence: [six-source capture](../evidence/f0.1-linux-gsr.md#six-track-extension-2026-10-25),
[full gates and binary identity](../evidence/native-application.md#six-track-follow-up-2026-10-25).

### Approved audio/desktop priorities (2026-10-25)

Application-audio selection, removal of the artificial Linux source-count cap, optional first
compatibility mix, and installation/diagnostic/shortcut hardening are implemented in source.
The UI stays Rune, lower crates stay independent of it, and no additional crate or dependency was
introduced. Uploads, AI captions and the Windows implementation remain out of scope.

Targeted preliminary checks passed, including real seven-source-plus-mix and application-plus-
microphone captures. **Full suite/release/installed smoke verification was deferred by the user**
while a full test command was being started; it is not marked complete. Interactive shortcut
rebinding and clean-machine dependency provisioning also remain outstanding. Details:
[audio-routing-hardening.md](../evidence/audio-routing-hardening.md).

## Optional future parallel work

Parallel agents are a future implementation option, **not approval to launch them now**. Obtain
fresh approval before dispatching workers. Start with no more than two independent workers and
one integrating coordinator; add concurrency only when boundaries are stable.

```text
M0 feasibility evidence
        |
M1 shared contracts and foundation (coordinator-owned)
        |
        +-- Linux backend --------+
        +-- Windows backend -----+--> Controller/finalization integration
        |
        +-- Native media jobs ---+
        +-- Editor UI -----------+--> Real-file editor integration
        +-- Gallery/settings ----+
                                      |
                          Packaged validation and release review
```

The diagram shows independent work packages, not permission to run every branch simultaneously.
Choose one safe pair at a time, for example Linux/Windows adapters or editor UI/media jobs after
their data contract exists.

### Ownership rules

- The coordinator approves exact future source paths before dispatch. No worker invents or expands
  its ownership into another worker's files.
- Shared manifests, lockfiles, schemas, generated bindings, routing entry points, release scripts,
  dependency upgrades, and engine decisions are coordinator-owned unless explicitly reassigned.
- Workers request contract changes instead of editing shared contracts concurrently.
- Use isolated branches/worktrees only after a Git repository exists and the user authorizes them.
- Never revert another worker's or the user's changes. Reconcile conflicting changes explicitly.
- A worker's implementation is not complete merely because it builds; its evidence must cover the
  assigned behavior and identify what was not testable on its machine.
- The coordinator integrates one bounded change at a time and runs cross-component tests. A separate
  read-only review can follow a completed slice when approved.

### Lightweight handoff and messages

Each assignment must state:

- Task ID and outcome.
- Agreed contract/version, allowed paths, and prohibited shared edits.
- Dependencies, fixtures, and acceptance tests.
- Platform/hardware available to the worker.
- Decisions the worker may make and decisions that require escalation.

Workers send messages only at useful boundaries: a blocker, required contract change, significant
finding, or completion. A completion report includes **changed files**, tests/commands and results,
runtime evidence, untested cases, new dependencies/licenses, and remaining risks. No automatic
commits, session forks, uploads, or unrelated edits are implied by a task assignment.

## Later backlog

Optional Linux libobs support, additional upload providers, wider codec/HDR support, richer game
profiles, and advanced editing are separate decisions after the alpha. Keep a justified backend
boundary now; do not build dormant implementations or placeholder features for that backlog.
