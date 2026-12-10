# Laqtah packaging

Packaging is split by platform. Linux is the active, buildable target. The Windows files are
implemented but have never been built or run on Windows; nothing here claims Windows support.

## Linux release package

`packaging/linux/build-package.sh` builds the release binary and writes a versioned tarball for
the current architecture. There is no AppImage, bundler crate or extra toolchain requirement.

```sh
packaging/linux/build-package.sh
```

Output:

```text
target/packaging/linux/laqtah-<version>-linux-<arch>/
target/packaging/linux/laqtah-<version>-linux-<arch>.tar.gz
target/packaging/linux/laqtah-<version>-linux-<arch>.tar.gz.sha256
```

The tarball contains:

- `laqtah` — the release binary;
- `laqtah.desktop` — the launcher entry;
- `laqtah.png` — the 256×256 icon;
- `install.sh` — the per-user installer (`PREFIX`, default `~/.local`);
- `README.md` — install, verify and uninstall instructions;
- `SHA256SUMS` — hashes of the files above.

`SOURCE_DATE_EPOCH` controls the archive timestamp. By default it is the current commit time, so
the same commit produces the same archive. `SKIP_BUILD=1` reuses `target/release/laqtah`, and
`VERSION` overrides the version read from the `laqtah-cli` package.

The script does not install packages, create system directories or change permissions. The
resulting package still uses the host `gpu-screen-recorder`, `ffmpeg` and `ffprobe`; the
installer checks for them and stops with a clear message when one is missing.

## Update feed

A private build ships with update checks disabled and no feed, so it makes no update network
request. To enable notify-only checks, point the persisted updater block at an HTTPS manifest:

```sh
laqtah command '{"command":"set_update_settings","feed_url":"https://example.com/laqtah/release.json","enabled":true}'
```

```json
{
  "version": "0.2.0",
  "url": "https://example.com/laqtah/laqtah-0.2.0-linux-x86_64.tar.gz",
  "notes": "Short plain-text release notes",
  "published_at": "2026-12-10T00:00:00Z",
  "sha256": "optional artifact SHA-256"
}
```

The controller checks at most once per day and only while idle (not recording, saving, exporting or
starting). Same/older versions and a skipped version are ignored. It never downloads, installs or
restarts anything; a newer version becomes a desktop notification and a row in
Settings → Environment. `sha256` is recorded for release verification but is not applied by the
app. Local file paths are accepted by the updater for tests, not by the production feed command.

## Windows package

`packaging/windows/package.ps1` stages `laqtah.exe`, the pinned `ffmpeg.exe`/`ffprobe.exe`
sidecars, the optional VC++ runtime and the optional RNNoise model, then writes a
`SHA256SUMS.txt`. Inno Setup 6 compiles `packaging/windows/laqtah.iss` when `ISCC.exe` is
available.

```powershell
pwsh -File packaging\windows\package.ps1 -FfmpegDir C:\deps\ffmpeg
```

The script never downloads FFmpeg. See [windows/README.md](windows/README.md) and
[docs/windows.md](../docs/windows.md) for the sidecar and clean-VM evidence that is still
required.

## Tag releases

`.github/workflows/release.yml` runs on `v*` tags. The Linux job formats, builds, runs the
library/UI tests, compiles the integration tests, builds the tarball and attaches it to the
GitHub release. The Windows job is a scaffold: it type-checks and tests the source and only
stages a package when the pinned FFmpeg sidecars are present in `third_party/ffmpeg/`. It never
runs the packaged application, so it is not runtime validation.

Run the same local checks before tagging:

```sh
cargo fmt --all --check
cargo build --workspace --locked
cargo test --workspace --lib
cargo test -p laqtah-ui
cargo test --no-run --workspace
```
