# Rust module split — 2026-10-22

## Scope

One root Cargo package (`clip`), with a library target (`clip_core`) and the application
binary. No additional packages, workspace, website or TypeScript frontend were introduced.
This change organizes the source and repairs the previously uncompiled GPUI draft; it is
not evidence that the whole application is complete.

## Changed areas

- `src/core/`: capture/controller, private IPC, contract, configuration, library and media
  modules. Internal imports use sibling paths; there is no GPUI or UI import in this folder.
- `src/ui/`: separate recording, gallery and editor views, plus controller request handling
  and waveform drawing. Blocking controller calls run on GPUI's background executor.
- `src/lib.rs`, `src/main.rs`, `src/selftest.rs`: explicit module paths instead of blanket
  root re-exports. The opt-in recording harness remains separate from unit tests.
- `Cargo.toml`: removed obsolete Tauri-style static/dynamic library output types. No new
  dependencies were added during this slice.
- `README.md`, `plan/*.md`, `AGENTS.md`: current single-package layout and the user's rule
  to use GPUI Kit's existing controls/layout components, not custom replacements.

GPUI Kit components now used include Sidebar/SidebarMenu, Label, Radio, Checkbox, GroupBox,
Button, Toolbar, StatusBar, Alert and Empty. Custom rendering is confined to waveform peaks.

Compilation also exposed errors in the prototype playback helpers. CPAL calls now match
the installed API, WAV format/channel fields are distinct, and the sample cursor advances
per output frame. These helpers are still not connected to the interface.

## Verification

| Command/check | Result |
| --- | --- |
| `cargo check --all-targets --locked` | Passed |
| `cargo build --locked` | Passed |
| `cargo fmt --all -- --check` | Passed |
| `cargo clippy --all-targets --all-features --locked -- -D warnings` | Passed |
| `cargo test --locked` | 16 passed, 0 failed; binary/doc tests contain no tests |
| `cargo metadata --no-deps --format-version 1 --locked` | One package; one library and one binary target |
| Search `src/core/` for GPUI/UI imports | No matches |

Tests cover the existing argument parser/stable clip IDs, UI reply/state handling,
viewport-bounded waveform bars, PCM mixing and WAV format parsing. They do not start
recording, open microphones, play tones or launch a window.

## Remaining work

Native video/audio preview is not wired up; the editor explicitly reports this and its
Play control is disabled. The prototype WAV reader still reads an entire file before
slicing, so bounded streaming/refills and synchronized playback remain open work.

No capture, export, GUI runtime, packaging, Windows, memory-budget or long-duration tests
were run in this slice. Older Tauri/WebKit results do not validate the new native interface.
No system packages or existing permissions were changed, and no Git operations were run.

Next: wire and validate native preview with a short multitrack fixture, keeping controls
on GPUI Kit components. Preserve the original recordings and avoid audible test tones.
