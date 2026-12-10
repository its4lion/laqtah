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
uses: `gpu-screen-recorder`, `ffmpeg` and `ffprobe`. Install them from your distribution's
supported package source first; the script never changes system packages or permissions.

The launcher is written to `$PREFIX/share/applications/laqtah.desktop` and the icon to
`$PREFIX/share/icons/hicolor/256x256/apps/laqtah.png`. Add `$PREFIX/bin` to your `PATH` if it is
not there already, then start **Laqtah**.

Open Settings → Environment to see the update status. Updates are notify-only: when a feed is
configured, Laqtah reports a newer release and opens nothing automatically.

## Verify

```sh
sha256sum -c SHA256SUMS
```

`SHA256SUMS` covers every packaged file except the checksum list itself. The package contains
the release binary, the desktop entry, the icon, the installer and this README.

## Uninstall

Remove `$PREFIX/bin/laqtah`, the desktop entry, the icon, and the application's private state
under `~/.config/clip` and `~/.local/state/clip`. Saved recordings are never removed by Laqtah
or this package.
