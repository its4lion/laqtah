# Laqtah packaging

Packaging is split by platform. Linux is the active, buildable target. The Windows files are
implemented but have never been built or run on Windows; nothing here claims Windows support.

## Linux artifacts

| Artifact | Build | Output |
| --- | --- | --- |
| Reproducible tarball | `packaging/linux/build-package.sh` | `target/packaging/linux/laqtah-<version>-linux-<arch>.tar.gz` |
| Debian package | `packaging/linux/package-linux.sh` (nfpm) | `target/packaging/linux/laqtah-<version>-linux-<label>.deb` |
| RPM package | `packaging/linux/package-linux.sh` (nfpm) | `target/packaging/linux/laqtah-<version>-linux-<label>.rpm` |
| Arch package | `packaging/aur/PKGBUILD` | built by `makepkg` |
| Nix package | `flake.nix` (repo root) | `nix build .` |

Every artifact gets a `.sha256` sidecar. `packaging/linux/verify-package.sh` checks a sidecar,
then inspects the tarball contents, Debian metadata or RPM metadata without installing anything.

```sh
packaging/linux/build-package.sh
packaging/linux/package-linux.sh
packaging/linux/verify-package.sh target/packaging/linux/laqtah-0.1.0-linux-x86_64.tar.gz
```

`package-linux.sh` requires **nfpm 2.48.0**; the release workflow downloads that exact version and
checks its SHA-256. Set `NFPM` to a local path when testing. `LAQTAH_BINARY` selects a specific
executable.

`SOURCE_DATE_EPOCH` controls archive timestamps and defaults to the current commit time.
`SKIP_BUILD=1` reuses `target/release/laqtah`; `VERSION` overrides the version read from the
`laqtah-cli` package. `package-linux.sh` normalizes prerelease versions for package metadata:
`0.1.0-dev.1` becomes `0.1.0~dev.1`, because RPM rejects a hyphen in `Version` and Debian orders
the tilde before the release. The artifact filename keeps the semver spelling. The packages use
`LAQTAH_MAINTAINER` when set, otherwise a placeholder maintainer that must be replaced before
public distribution.

The tarball contains the release binary, desktop entry, icon, `install.sh`, `README.md`,
`CHANGELOG.md` and `SHA256SUMS`. The nfpm deb/RPM install the binary, desktop entry, icon,
README and changelog into system paths. None of the scripts install packages, create system
directories or change permissions.

Runtime dependencies are `gpu-screen-recorder` for capture and `ffmpeg`/`ffprobe` for media
work. The tarball installer checks for all three and stops with a clear message. The nfpm
packages depend on `ffmpeg` and the display/audio libraries Rune loads at runtime, and recommend
`gpu-screen-recorder` and `mesa-vulkan-drivers` because distributions name the recorder and
drivers differently.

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
icon and changelog. It is built in `check-linux.yml` with `nix flake check --no-build` and
`nix build .#packages.x86_64-linux.default`. The Rune Git dependency hash is pinned in
`packaging/nix/package.nix`; refresh it when the Rune revision changes.

## Update feed

The default feed is hosted on the public GitHub `dev-notes` branch:

```text
https://raw.githubusercontent.com/its4lion/laqtah/dev-notes/release.json
```

It carries both channels in one `releases` document. The one-commit `dev-notes` branch holds
`release.json` and `dev-notes.json`; the release workflow replaces it after publishing the GitHub
release (or pre-release for dev). Dev builds use `dev-notes.json` to show changes since the
running build. The repository has to be public for those raw URLs to work.

New installs start with automatic checks off and the public feed prefilled, so no update network
request happens until the person enables checks. Settings → Environment can still replace the
feed URL and choose **Stable** or **Dev**. Automatic checks run at most once a day and only while
the recorder is idle. Manual checks work with automatic checks off. Nothing downloads, installs or
restarts automatically.

A single-release manifest describes one channel:

```json
{
  "channel": "stable",
  "version": "0.2.0",
  "url": "https://github.com/its4lion/laqtah/releases/download/v0.2.0/laqtah-0.2.0-linux-x86_64.tar.gz",
  "notes": "Plain-text release notes",
  "published_at": "2026-12-10T00:00:00Z",
  "sha256": "artifact SHA-256"
}
```

The combined feed uses the same entries under a channel map:

```json
{
  "releases": {
    "stable": { "version": "0.2.0", "url": "https://github.com/…/laqtah-0.2.0-linux-x86_64.tar.gz", "notes": "…" },
    "dev": { "version": "0.3.0-dev.4", "url": "https://github.com/…/laqtah-0.3.0-dev.4-linux-x86_64.tar.gz", "notes": "…" }
  }
}
```

Stable updates require a newer version; Dev builds follow the channel's current build record
instead of comparing semver. A skipped version is ignored. `sha256` is checked by the release
scripts and published for people who verify downloads; the application itself never downloads or
applies it. `packaging/linux/build-manifest.sh` writes the single-release form from
`docs/releases/<version>.md` for stable releases, the tarball checksum and the final release
URL; `.github/release/publish_state.py` merges it into the `dev-notes` branch state.

## Release notes and channels

`docs/releases/<X.Y.Z>.md` is the source of truth for stable user-facing notes and is required
before dispatching a stable release. A stable build shows its own version's page in **What's
New**; dev builds follow `dev-notes.json` generated from first-parent commits since the previous
dev build. The release workflow uses the same stable file as the GitHub release notes.

- `stable` — releases such as `v0.2.0`; plain `MAJOR.MINOR.PATCH` versions, GitHub Latest.
- `dev` — automatic on every push to `dev` as `0.0.0-dev-<run number>`; GitHub pre-releases.

Tags never trigger a release; the publish job creates `v<version>` only after build,
verification and signing succeed.

## Release workflow

`.github/workflows/release.yml` is manual (`check`, `dev`, `stable`). Pull requests run only
`.github/workflows/compile.yml` (format + clippy); the full suites are reusable workflows called
for `check` and `stable` release candidates. There is no tag-push or main-push release trigger.

1. **plan** — derives the version, channel and tag. `check` and `dev` get a prerelease version;
   `stable` uses the workspace version.
2. **check-linux / check-windows** — full Linux unit/UI tests, integration-test compilation,
   clippy and the reusable Windows source check. They run for `check` and `stable`, not `dev`.
3. **build** — `build-linux.yml` runs on Ubuntu 22.04 (glibc 2.35), stamps the version with
   `scripts/set-version.sh`, builds the release binary, checks the glibc 2.36 ceiling, and writes
   the tarball, deb, RPM and manifest. No secrets, read-only repository access, unsigned output.
4. **verify** — checks the build's digest output, every sidecar, the manifest and the glibc
   floor, then installs the deb on Debian 12 and the RPM on Fedora 42.
5. **sign** — runs in the `release` environment and signs the checksums and manifest with
   `MINISIGN_SECRET_KEY` (an unencrypted minisign key). A stable release fails without a key;
   non-stable builds may be unsigned and say so in the job summary.
6. **publish** — writes the verified GitHub release. It downloads the artifacts, checks the
   digest and sidecars again, writes the notes from the manifest, creates the tag during publish
   and uploads the assets. `check` never publishes or tags.
7. **feed** — after a successful dev/stable publish, merges the release entry into the `feed`
   branch's `release.json` and commits `stable.json` / `dev.json`. Dev releases also generate
   `dev-notes.json` from the merged PR titles. The feed has no secrets and only writes that
   branch.

The Windows workflow is a source check only. It builds, runs library tests, compiles integration
tests and runs clippy; it never runs the packaged application, so it is not runtime validation.

Run the same local checks before dispatching a release:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --workspace --locked
cargo nextest run --workspace --lib --locked
cargo nextest run -p laqtah-ui --lib --locked
cargo nextest list --workspace --locked
```

The Nix package is checked in `check-linux.yml` with `nix flake check --no-build` and
`nix build .#packages.x86_64-linux.default`.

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
