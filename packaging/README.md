# Laqtah packaging

Packaging is split by platform. Linux is the active, buildable target. The Windows files are
implemented but have never been built or run on Windows; nothing here claims Windows support.

## Linux artifacts

| Artifact | Build | Output |
| --- | --- | --- |
| Reproducible tarball | `packaging/linux/build-package.sh` | `target/packaging/linux/laqtah-<version>-linux-<arch>.tar.gz` |
| Debian package | `packaging/linux/build-deb.sh` | `target/packaging/linux/laqtah_<version>_<arch>.deb` |
| RPM package | `packaging/linux/build-rpm.sh` | `target/packaging/linux/laqtah-<version>-1.<arch>.rpm` |
| Arch package | `packaging/aur/PKGBUILD` | built by `makepkg` |
| Nix package | `flake.nix` (repo root) | `nix build .` |

Every artifact gets a `.sha256` sidecar. `packaging/linux/verify-package.sh` checks a sidecar,
then inspects the tarball contents, Debian metadata or RPM metadata without installing anything.

```sh
packaging/linux/build-package.sh
packaging/linux/build-deb.sh
packaging/linux/build-rpm.sh
packaging/linux/verify-package.sh target/packaging/linux/laqtah-0.1.0-linux-x86_64.tar.gz
```

`SOURCE_DATE_EPOCH` controls archive timestamps and defaults to the current commit time.
`SKIP_BUILD=1` reuses `target/release/laqtah`; `VERSION` overrides the version read from the
`laqtah-cli` package. The Debian package uses `LAQTAH_MAINTAINER` when set, otherwise a
placeholder maintainer that must be replaced before public distribution.

The tarball contains the release binary, desktop entry, icon, `install.sh`, `README.md`,
`CHANGELOG.md` and `SHA256SUMS`. The Debian and RPM packages install the same binary and
launcher into system paths. None of the scripts install packages, create system directories or
change permissions.

Runtime dependencies are `gpu-screen-recorder` for capture and `ffmpeg`/`ffprobe` for media
work. The tarball installer checks for all three and stops with a clear message. Debian and RPM
declare `ffmpeg` as a dependency and recommend `gpu-screen-recorder`, because not every
distribution packages the recorder under that exact name.

## AUR

`packaging/aur/PKGBUILD` builds `laqtah-git` from the repository. Validate the metadata with:

```sh
cd packaging/aur
makepkg --printsrcinfo > .SRCINFO
```

The AUR package is a template until the repository is public and a release tarball has a stable
URL. `laqtah-bin` can be added later by pointing `source` at the release tarball and filling
`sha256sums`.

## Nix

```sh
nix build .
./result/bin/laqtah --version
```

The root `flake.nix` calls `packaging/nix/package.nix`, which builds the workspace with
`rustPlatform.buildRustPackage` and the pinned `Cargo.lock`. It includes the desktop entry,
icon and changelog. The derivation has not been built on this Linux host because Nix is not
installed here; validate it on a Nix system before publishing a Nix package.

## Update feed

A private build ships with update checks disabled and no feed, so it makes no update network
request. Settings → Environment accepts an HTTPS manifest URL and a **Stable** or **Dev**
channel. Automatic checks run at most once a day and only while the recorder is idle. Manual
checks work with automatic checks off. Nothing downloads, installs or restarts automatically.

A single-release manifest describes one channel:

```json
{
  "channel": "stable",
  "version": "0.2.0",
  "url": "https://example.com/laqtah/laqtah-0.2.0-linux-x86_64.tar.gz",
  "notes": "Plain-text release notes",
  "published_at": "2026-12-10T00:00:00Z",
  "sha256": "artifact SHA-256"
}
```

A feed may instead publish both channels in one document:

```json
{
  "releases": {
    "stable": { "version": "0.2.0", "url": "https://example.com/stable", "notes": "…" },
    "dev": { "version": "0.3.0-dev.4", "url": "https://example.com/dev", "notes": "…" }
  }
}
```

Same or older versions and a skipped version are ignored. `sha256` is checked by the release
scripts and published for people who verify downloads; the application itself never downloads
or applies it. `packaging/linux/build-manifest.sh` writes the single-release form from
`CHANGELOG.md`, the tarball checksum and the final release URL.

## Release notes and channels

`CHANGELOG.md` is the source of truth for user-facing notes. A stable build shows its own
version's section in **What's New**; a dev build shows `Unreleased`. The release workflow copies
the same text into the update manifest, so the app and the feed agree.

- `stable` — tags such as `v0.2.0`; plain `MAJOR.MINOR.PATCH` versions.
- `dev` — tags or dispatches such as `v0.3.0-dev.1`; prerelease versions.

The manual dispatch path builds first and creates the tag only during publish. A tag push has
already created its tag; the workflow still verifies every artifact before publishing.

## Tag releases

`.github/workflows/release.yml` separates the release into jobs:

1. **plan** — derives version, channel and tag from the tag or dispatch input.
2. **linux** — format, build, library/UI tests, integration-test compilation, tarball, deb, RPM
   and manifest. This job has no secrets and read-only repository access.
3. **verify** — downloads the artifacts, checks every sidecar, inspects each package and checks
   that the manifest version/channel/checksum match the tarball.
4. **sign** — runs in the `release` environment, verifies again and signs the checksums with
   `MINISIGN_SECRET_KEY` when that secret is configured (an unencrypted minisign secret key).
   Without a key it publishes unsigned checksums and says so in the job summary.
5. **publish** — the only job with `contents: write`. It downloads verified artifacts, checks
   the sidecars again, writes the release notes from the manifest and uploads the assets.

The Windows job is a source-check scaffold: it type-checks and tests the source and only stages
a package when the pinned FFmpeg sidecars are present in `third_party/ffmpeg/`. It never runs
the packaged application, so it is not runtime validation.

Run the same local checks before tagging:

```sh
cargo fmt --all --check
cargo build --workspace --locked
cargo test --workspace --lib
cargo test -p laqtah-ui
cargo test --no-run --workspace
```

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

## License

The workspace crates declare MIT. A root `LICENSE` file and the final redistribution decision
are still pending; do not publish binaries until that is resolved.
