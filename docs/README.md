# Laqtah — implementation plan

Status: the Linux application is built and exercised on the target machine. Windows validation is deferred.

This folder is the source of truth for the agreed MVP. It contains documentation only.
`Laqtah` is the product name; older Clip labels are being migrated.

## Read in this order

1. **This document** — product requirements, boundaries, and open decisions.
2. [Architecture](architecture.md) — components, media flows, and platform integration.
3. [Delivery](delivery.md) — milestones, dependencies, and optional future parallel work.
4. [Validation](validation.md) — evidence required before calling a feature supported.

## Development tooling and installed skills

The application is **Rust with Rune** and uses Cargo. The root `Cargo.toml` is a workspace of
focused crates under `crates/`. No website, JavaScript/TypeScript frontend or monorepo of
unrelated applications.

Skills are local developer tooling, not application source. Install them project-locally where
OpenCode discovers them; `.agents/`, `skills/`, `skill.json` and `skills-lock.json` are ignored
by Git and are never committed.

These approved skills are guidance for this project:

| Skill | Source |
| --- | --- |
| `svelte-code-writer` | `sveltejs/ai-tools` |
| `svelte-core-bestpractices` | `sveltejs/ai-tools` |
| `rust-best-practices` | `apollographql/skills` |
| `frontend-design` | `anthropics/skills` |
| `web-design-guidelines` | `vercel-labs/agent-skills` |
| `vitest` | `antfu/skills` |
| `verification-before-completion` | `obra/superpowers` |

Load skills when relevant rather than loading every reference for every task. Their examples must
be adapted to this project's Rust stack, desktop scope, and privacy requirements.
The previously installed Svelte/Vitest skills are retained but are not applicable to this app.
Skills do not authorize subagents, extra dependencies, scope changes, or application implementation.
Subagents still require fresh user approval, even when a skill suggests delegation. Optional skills
from the research shortlist are not installed.

## Packaging and release commands

Linux is the active packaging target. The release scripts build a reproducible versioned tarball
and both the deb and RPM with pinned nfpm. AUR and Nix inputs live under `packaging/aur/` and
`packaging/nix/`; the root `flake.nix` builds the Nix package.

```sh
packaging/linux/build-package.sh
packaging/linux/package-linux.sh
packaging/linux/verify-package.sh target/packaging/linux/laqtah-0.1.0-linux-x86_64.tar.gz
```

Output goes to `target/packaging/linux/`. `SKIP_BUILD=1` reuses the existing release binary,
`VERSION` overrides the package version and `SOURCE_DATE_EPOCH` controls archive timestamps.
`package-linux.sh` builds both the deb and RPM with pinned nfpm and normalizes prerelease
versions for the package metadata.

Pull requests run `.github/workflows/compile.yml`: format and clippy on Linux and Windows, with
no build or test step. Full suites are reusable workflows in `check-linux.yml` and
`check-windows.yml`; release candidates run them for `check` and `stable`.

`.github/workflows/release.yml` is manual (`check`, `dev`, `stable`). Linux packages are built
on Ubuntu 22.04 (glibc 2.35) and checked against a glibc 2.36 ceiling. Verification checks the build digest,
every sidecar, the manifest, the glibc floor and installs the deb/rpm in Debian 12/Fedora
containers. Signing runs in the `release` environment and is mandatory for stable. Build jobs
have no secrets; publish writes the GitHub release and the feed job writes the public `feed`
branch after a successful dev/stable publish. The feed URL is
`https://raw.githubusercontent.com/its4lion/laqtah/feed/release.json`; the repository must be
public for it to work. The Windows workflow is a source check only; no Windows runtime support is
claimed.

CLI checks in CI run `cargo clippy --workspace --all-targets --locked -- -D warnings`. Library
and interface tests run through `cargo nextest` with the `ci` profile.
Local release builds use `scripts/set-version.sh` to stamp one version across the workspace.

User-facing changes belong in [CHANGELOG.md](../CHANGELOG.md). Stable builds show their own
version's section in **What's New**; dev builds show the generated changes since the running
build, falling back to `Unreleased`. See [packaging/README.md](../packaging/README.md) and
[releases](releases/README.md) for the manifest format, channels and release-notes rules.

## Product goal

A clean, local-first game clipper that records quietly in the background, saves the
recent past on a shortcut, and includes a focused editor for trimming and balancing
separate audio-device tracks. No forced account, cloud service, watermark, or user
terminal commands.

The main workflow is:

**Choose capture/audio sources → fill replay buffer → save → preview → trim → balance audio → export.**

## Confirmed decisions

| Area | Decision |
| --- | --- |
| Desktop shell and backend | Rust only; no Tauri and no embedded webview |
| Interface | Rune components; custom drawing only for media-specific surfaces |
| Project structure | One Cargo package with Rust modules; no website or monorepo |
| Platforms | Windows and Linux; Windows 10 and 11 are available for testing |
| Initial Linux test setup | CachyOS, KDE Plasma, NVIDIA |
| Linux capture/replay | `gpu-screen-recorder` (GSR) only |
| Windows capture/replay | WGC video, WASAPI audio and a bundled FFmpeg encoder with our own RAM/disk replay ring, a continuous Matroska full-session writer and a WASAPI microphone meter; source-only until the Windows gate runs |
| Media processing | Bundled FFmpeg and ffprobe |
| Default replay duration | **5 minutes**, configurable; the default save also requests the last 5 minutes |
| Default recording quality | **1080p30**, with user-selectable supported resolutions and frame rates |
| Capture selection | Window/monitor selection can change; remember the latest accepted selection |
| Save shortcut | User-configurable and persistent; do not assume a universally available binding |
| Audio | Select compatible physical/virtual devices or application audio; separate track per source; optional combined first playback track |
| Editor | One video clip, real waveforms, trimming, independent audio gain/mute, undo/redo, export |
| Originals | Preserve original recordings; keep edits separately |
| Saved-clip cleanup | **Never automatically delete saved clips** |
| Installation | No required terminal commands, manual systemd units, or input-group membership |
| Sharing | Local export first; optional upload integrations are deferred |
| License | Decide before release; dependency and source-reuse obligations must be reviewed earlier |

The earlier 60-second replay default is superseded. The user's later native-Rust decision
replaces the Tauri/Svelte interface and the interim Iced proposal; Rune is the selected UI.
Linux libobs is deferred. The Windows path is WGC + WASAPI + bundled FFmpeg, not libobs; it is
implemented in source and still unvalidated.

## MVP requirements

### Background recording

- Keep encoded replay packets in RAM, with a configurable duration and an explicit memory-budget
  policy. Distinguish engine-enforced limits from estimates.
- Save through the selected engine without stopping capture for normal replay saves.
- Report real states: stopped, requesting permission, starting, filling, ready, saving, or failed.
- Show available replay history; a newly started buffer does not contain five minutes yet.
- Confirm save completion from the engine before claiming that a clip was saved.
- Changing capture, quality, or audio configuration may restart the buffer. Explain the loss of
  unsaved history and do not silently switch to a broader capture target.
- Keep the background recorder independent of the editor's lifetime.

### Audio sources

- Discover sources generically, without VoiceMeeter/Sonar/Discord-specific integrations.
- Capture output devices through their compatible loopback/monitor source, not as microphone inputs.
- Let users select and label sources; persist identity and order where the platform permits.
- Record only selected sources. Microphone access is not implicitly enabled for unrelated features.
- If a device disappears, show the affected source and never silently substitute a different device.
- Show the validated source count as information, not an artificial Linux restriction. Enforce a
  numeric capacity only when the backend has one; keep the replay memory preflight checks.
- Application selection is explicit and scoped; never substitute all desktop audio when an app
  is silent or unavailable. Refresh the list when an application starts producing audio.
- An optional combined first track serves ordinary players. The editor must exclude that track
  from independent controls and mixing; the memory estimate counts the additional encoded stream.
- The app does not create virtual devices, change system-wide routing, or separate an already mixed signal.

### Gallery and quick editor

- List recordings from ordinary folders, with thumbnails, duration, date, and game tags when available.
- Use per-game folders when game identity is known; use a clear fallback folder when it is not.
- Make game detection best-effort metadata, not a requirement for recording or saving.
- Open one recording in an in-app video preview with a lane for each editable audio source.
- Use real cached waveform peaks; gains/mutes must be audible during preview and reflected in export.
- Apply one trim interval to the aligned video and audio sources; independent audio placement is not an MVP feature.
- Offer undo/redo and preserve edit state without modifying the recording.
- Produce a normal playable export with the chosen audio mix. Advanced preservation of separate export
  tracks can follow after the basic export path is reliable; originals always retain their source tracks.

### Privacy and file safety

- Core capture, browsing, editing, and export work offline and without an account.
- No public HTTP server, automatic tunnel, telemetry, or mandatory upload service in the MVP.
- Permission dialogs are acceptable; they must explain what will be captured.
- Never overwrite an original automatically. Use a distinct export path and collision-safe naming.
- Automatic eviction applies only to app-managed derived caches, never saved recordings or exports.
- Do not delete or alter media found in the library merely because it was not created by the app.

## Explicitly out of scope

- Optional **Linux libobs** backend or a Linux engine selector.
- A custom Windows replay/encoding engine based on `windows-capture`.
- A Rust-native GUI or a rewrite of FFmpeg/GSR/OBS media internals.
- Multi-video montages, layered compositing, transitions, titles, or effects.
- Voice-triggered saves, AI captions, automatic kill detection, webcam/key overlays.
- Built-in public sharing, social feeds, accounts, cloud backup, or upload providers.
- Virtual-device creation, vendor-specific mixer integration, ASIO, or arbitrary interface-channel splitting.
- HDR, HEVC, and AV1 as launch requirements. Start with an SDR H.264/AAC compatibility baseline.

## Engineering decisions to validate, not user promises

| Decision | Working direction | Gate |
| --- | --- | --- |
| Audio capacity | No artificial Linux source-count ceiling; show validated count separately from real backend capacity. Optional first compatibility mix | Seven-source and app-plus-input short captures exercised; independent editing/export excludes the mix. Long-run memory and other platforms remain separate gates |
| Recording bitrate | Explicit, configurable, memory-aware preset; **15 Mbps** default at 1080p30 | Re-measure on the final package; the list is 3–100 Mbps |
| Native process layout | Background recorder plus on-demand editor/UI process | **Done on Linux:** the recorder survives the editor closing; a second instance is refused |
| Preview | Native frame decoding and Rust audio mixing with a shared clock; native waveform rendering | **Done on Linux:** multitrack playback, seeking and export agreement are verified; the earlier webview evidence does not apply |
| Linux package | Choose one primary alpha format after testing portals, codecs, audio, and background operation together | Packaging feasibility is an M0 gate |
| Windows baseline | Windows 10/11 targets; minimum supported build must be recorded | Verify against the pinned FFmpeg build, WGC/WASAPI build floors and runtime versions |
| Game detection | Local process/app metadata and Steam/Proton information where accessible; manual correction/fallback | Must not block capture or require broad sandbox escape permissions |
| Startup behavior | Start recording after completed onboarding when the app runs; OS login autostart is opt-in | Verify permission/session restoration and visible recording state |

No blanket claim of 30–50 MB total RAM, negligible CPU usage, sub-second exports, or support for every
GPU/compositor is part of this plan. Publish measured results and verified support instead.

## Remaining non-blocking decisions

- Final app name, identifiers, and branding before public packaging.
- Exact test GPU models, drivers, Windows builds, display modes, and portal/runtime versions.
- Final license and compliant redistribution/source-provision strategy before publishing binaries.
- Primary Linux package and signing/update strategy after the feasibility results.

Do not add implementation code merely to complete this planning folder. Future implementation starts
with the bounded feasibility work in [Delivery](delivery.md).
