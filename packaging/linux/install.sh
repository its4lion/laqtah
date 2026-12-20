#!/usr/bin/env bash
# Installs Laqtah for the current user. No root, no system directories.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
prefix="${PREFIX:-$HOME/.local}"
prefix="$(realpath -m "$prefix")"
case "$prefix" in
  *$'\n'*|*$'\r'*) echo "The install prefix must not contain line breaks." >&2; exit 1 ;;
esac
bindir="$prefix/bin"
datadir="$prefix/share"

binary="${LAQTAH_BINARY:-${CLIP_BINARY:-}}"
# A release tarball carries its binary next to this script; a source checkout builds instead.
if [ -z "$binary" ] && [ -x "$here/laqtah" ]; then
  binary="$here/laqtah"
fi
for dependency in gpu-screen-recorder ffmpeg ffprobe; do
  if ! command -v "$dependency" >/dev/null 2>&1; then
    echo "Missing runtime dependency: $dependency. Install it from your distribution's supported package source, then retry. No system packages or permissions were changed." >&2
    exit 1
  fi
done

if [ -z "$binary" ]; then
  if ! command -v cargo >/dev/null 2>&1; then
    echo "Cargo is required for a source install. A staged release can instead set LAQTAH_BINARY to its Laqtah executable." >&2
    exit 1
  fi
  echo "Building Laqtah (release)…"
  cargo build --release --locked --manifest-path "$root/Cargo.toml"
  binary="$root/target/release/laqtah"
fi
if [ ! -f "$binary" ] || [ ! -x "$binary" ]; then
  echo "LAQTAH_BINARY must name an executable Laqtah release binary." >&2
  exit 1
fi

install -Dm755 "$binary" "$bindir/laqtah"
# Desktop launchers need an absolute executable: a GUI session need not inherit the shell PATH.
# Escape the desktop-entry string layer as well as its Exec quoting layer.
launcher="$bindir/laqtah"
launcher="${launcher//\\/\\\\\\\\}"
launcher="${launcher//\"/\\\\\"}"
launcher="${launcher//\$/\\\\\$}"
launcher="${launcher//\`/\\\\\`}"
launcher="${launcher//%/%%}"
mkdir -p "$datadir/applications"
while IFS= read -r line; do
  case "$line" in
    Exec=*) printf 'Exec="%s"\n' "$launcher" ;;
    *) printf '%s\n' "$line" ;;
  esac
done < "$here/laqtah.desktop" > "$datadir/applications/laqtah.desktop"
if [ -f "$here/laqtah.png" ]; then
  install -Dm644 "$here/laqtah.png" "$datadir/icons/hicolor/256x256/apps/laqtah.png"
fi

echo
echo "Installed to $bindir/laqtah"
echo "Add $bindir to your PATH if it is not there already."
echo "Choose capture sources in Laqtah. Register the save key from Settings → Desktop."
echo "Read-only checks: $bindir/laqtah doctor"
