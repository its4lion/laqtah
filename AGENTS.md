# Project rules

## Shape

- Laqtah (Arabic: لقطة) is one Rust workspace with one root `Cargo.toml`. All code lives in
  focused crates under `crates/`; there is no root `src/` and no `laqtah-core`. Do not
  reintroduce either.
- Use Cargo. There is no website, Tauri, webview or TypeScript frontend.

## Crate layering

Dependencies point downward. Lower crates must never depend on `laqtah-controller`,
`laqtah-cli` or `laqtah-ui`.

- `laqtah-contract` — shared typed protocol: commands, replies, clip metadata, edit model.
- `laqtah-storage` — configuration, settings transactions, atomic file helpers, ids.
- `laqtah-update` — notify-only release manifest parsing, version comparison and idle gating.
- `laqtah-ipc` — private controller IPC and single-window activation/quit.
- `laqtah-media` — library, probing, editor, playback and exports.
- `laqtah-session` — the managed GSR process and its private session IPC.
- `laqtah-capabilities` — capture targets, audio sources and quality options.
- `laqtah-engine` — the `Recorder` contract and the GSR/WGC adapters only.
- `laqtah-detect` — active-window/game detection; no capture dependency.
- `laqtah-client` — typed controller client, socket discovery and owned controller startup.
- `laqtah-controller` — long-running controller, tray/notifications, diagnostics, selftest and
  controller startup.
- `laqtah-cli` — the only `laqtah` binary and the integration test suite.
- `laqtah-ui` — the Rune interface library, called by `laqtah-cli`.

Add a focused crate when a responsibility does not belong in an existing one. Do not create
circular dependencies or a second binary target for test convenience.

## Interface

- `laqtah-ui` uses Rune. Use Rune's existing components for controls and layout; do not
  recreate them with custom drawing.
- Rune is pinned to a git revision in `crates/laqtah-ui/Cargo.toml`. Rune's own
  `[patch.crates-io]` entries are ignored through a git dependency, so the workspace root
  patches the same crates from Rune's repository at the same revision (see `[patch.crates-io]`
  in the root `Cargo.toml`). Bump every `rev` there together with the Rune dependency.
- Custom rendering is reserved for media-specific surfaces such as video frames and waveform
  lanes.
- The UI must use the typed contract through `laqtah-client`. It must not launch or talk to the
  capture engine directly. The editor's picture and waveforms come from `laqtah-media`, which
  decodes saved files and never the live capture.
- `laqtah-ui` is a library; `laqtah-cli` owns the single `laqtah` binary. Controller startup uses
  `current_exe controller run`, so do not add a second application binary.
- Use “Laqtah” in new user-facing text and documentation. Legacy “Clip” labels remain only in
  historical plan text; migrate them rather than adding more.
- Add user-facing changes to `docs/releases/<version>.md`. Stable builds read their own
  version's page in **What's New**; dev builds read `dev-notes.json` from the feed. Use the
  product's own Stable/Dev channel names; do not copy another product's release terminology into
  the app or docs.

## Working practice

- Follow `docs/`. The Linux path is the active target. Windows is implemented in source
  (WGC + WASAPI + bundled FFmpeg) but unvalidated; never claim Windows support from a Linux build.
- Routine checks: `cargo fmt --all --check`,
  `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo build --workspace`,
  `cargo nextest run --workspace --lib --locked`, `cargo nextest run -p laqtah-ui --lib --locked`,
  `cargo nextest list --workspace --locked`, and a Rune `--snap` render when changing the UI.
- Do not run capture, audio, lifecycle, app or workflow integration tests as routine checks.
  They need a real graphical/audio session and should be run deliberately at final validation.
- Do not start long captures or play audible test tones without asking.
- Ask before installing system packages or changing existing permissions.
- Do not initialize Git, commit or push without approval.
- Do not dispatch subagents or install additional skills without fresh user approval.
