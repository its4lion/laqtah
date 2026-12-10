#!/usr/bin/env bash
# Builds the Debian package from an existing release binary.
#
#   packaging/linux/build-deb.sh
#
# Output: target/packaging/linux/laqtah_<version>_<arch>.deb
#         target/packaging/linux/laqtah_<version>_<arch>.deb.sha256
#
# Set SKIP_BUILD=1 to reuse target/release/laqtah, and VERSION to override the version read
# from the laqtah-cli package. The package is built with dpkg-deb and never installs itself.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"

if ! command -v dpkg-deb >/dev/null 2>&1; then
  echo "dpkg-deb is required to build the Debian package." >&2
  exit 1
fi

if [ "${SKIP_BUILD:-0}" != "1" ]; then
  echo "== cargo build --release --locked (laqtah-cli)"
  cargo build --release --locked -p laqtah-cli
fi

binary="$root/target/release/laqtah"
if [ ! -x "$binary" ]; then
  echo "Missing $binary. Build the release binary or run without SKIP_BUILD=1." >&2
  exit 1
fi

version="${VERSION:-}"
if [ -z "$version" ]; then
  pkgid="$(cargo pkgid -p laqtah-cli)"
  version="${pkgid##*#}"
fi
if [ -z "$version" ]; then
  echo "Could not read the laqtah-cli version; set VERSION explicitly." >&2
  exit 1
fi

host_arch="$(uname -m)"
case "$host_arch" in
  x86_64|amd64) deb_arch=amd64 ;;
  aarch64|arm64) deb_arch=arm64 ;;
  *) echo "Unsupported Debian architecture: $host_arch" >&2; exit 1 ;;
esac

name="laqtah_${version}_${deb_arch}"
out_dir="$root/target/packaging/linux"
stage="$out_dir/deb/$name"
deb="$out_dir/$name.deb"

rm -rf "$stage"
mkdir -p "$stage/DEBIAN" \
  "$stage/usr/bin" \
  "$stage/usr/share/applications" \
  "$stage/usr/share/icons/hicolor/256x256/apps" \
  "$stage/usr/share/doc/laqtah"

install -m 755 "$binary" "$stage/usr/bin/laqtah"
install -m 644 "$root/packaging/linux/laqtah.desktop" "$stage/usr/share/applications/laqtah.desktop"
install -m 644 "$root/packaging/linux/laqtah.png" "$stage/usr/share/icons/hicolor/256x256/apps/laqtah.png"
install -m 644 "$root/packaging/linux/README.md" "$stage/usr/share/doc/laqtah/README.md"
install -m 644 "$root/CHANGELOG.md" "$stage/usr/share/doc/laqtah/CHANGELOG.md"

installed_kb="$(du -sk "$stage/usr" | cut -f1)"
maintainer="${LAQTAH_MAINTAINER:-Laqtah maintainers <maintainers@laqtah.invalid>}"
cat > "$stage/DEBIAN/control" <<EOF
Package: laqtah
Version: $version
Section: video
Priority: optional
Architecture: $deb_arch
Maintainer: $maintainer
Installed-Size: $installed_kb
Depends: ffmpeg, libasound2
Recommends: gpu-screen-recorder
Homepage: https://github.com/its4lion/laqtah
Description: Local-first game clipper
 Laqtah records games in the background, keeps a replay buffer and saves the recent past on
 a shortcut. It includes a clip library and a focused editor for trimming and balancing
 separate audio tracks.
 .
 Capture needs gpu-screen-recorder; probing, playback and export need FFmpeg.
EOF

mkdir -p "$out_dir"
rm -f "$deb" "$deb.sha256"
if [ -n "${SOURCE_DATE_EPOCH:-}" ]; then
  export SOURCE_DATE_EPOCH
fi
dpkg-deb --root-owner-group --build "$stage" "$deb" >/dev/null
(
  cd "$out_dir"
  sha256sum "$(basename "$deb")" > "$(basename "$deb").sha256"
)

echo
echo "Package:  $deb"
echo "Checksum: $deb.sha256"
