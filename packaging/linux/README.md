# Laqtah Linux package

This tarball is a per-user build of Laqtah for the architecture in its name. It is not a system
package and needs no root access.

## Install

```sh
tar -xzf laqtah-<version>-linux-<arch>.tar.gz
cd laqtah-<version>-linux-<arch>
./install.sh
```

`install.sh` installs to `~/.local` unless `PREFIX` is set. It requires the runtime tools Laqtah
uses: `gpu-screen-recorder`, `ffmpeg` and `ffprobe`, plus the GStreamer 1.0 runtime and its
base, good and libav plugin packages for clip playback. Install them from your distribution's
supported package source first; the script never changes system packages or permissions.

The launcher is written to `$PREFIX/share/applications/laqtah.desktop` and the icon to
`$PREFIX/share/icons/hicolor/256x256/apps/laqtah.png`. Add `$PREFIX/bin` to your `PATH` if it is
not there already, then start **Laqtah**.

Open Settings → Environment to choose the **Stable** or **Dev** channel and turn automatic
checks on or off. The public GitHub feed is already filled in; replace it with another HTTPS
manifest if needed. Updates are notify-only: a newer release appears beside **Check for
updates**, with its notes, and nothing is downloaded or installed automatically. **What's new**
shows the notes bundled with this build.

## Verify

```sh
sha256sum -c SHA256SUMS
```

`SHA256SUMS` covers every packaged file except the checksum list itself. The package contains
the release binary, the desktop entry, the icon, the installer, this README and the changelog.

## Uninstall

Remove `$PREFIX/bin/laqtah`, the desktop entry, the icon, and the application's private state
under `~/.config/clip` and `~/.local/state/clip`. If **Start at login** was enabled, also remove
`~/.config/autostart/laqtah.desktop`. Saved recordings are never removed by Laqtah or this
package.
