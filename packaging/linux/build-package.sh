#!/usr/bin/env bash
# Builds a reproducible, versioned Laqtah release tarball.
#
#   packaging/linux/build-package.sh
#
# Output: target/packaging/linux/laqtah-<version>-linux-<arch>.tar.gz
#         target/packaging/linux/laqtah-<version>-linux-<arch>.tar.gz.sha256
#
# The tarball contains the release binary, desktop entry, icon, install.sh, README, changelog
# and SHA256SUMS. Set SKIP_BUILD=1 to reuse target/release/laqtah, or VERSION to override the
# version taken from the laqtah-cli package.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"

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
pkgid=""
if [ -z "$version" ]; then
  pkgid="$(cargo pkgid -p laqtah-cli)"
  version="${pkgid##*#}"
fi
if [ -z "$version" ] || { [ -n "$pkgid" ] && [ "$version" = "$pkgid" ]; }; then
  echo "Could not read the laqtah-cli version; set VERSION explicitly." >&2
  exit 1
fi

arch="$(uname -m)"
case "$arch" in
  amd64) arch=x86_64 ;;
  arm64) arch=aarch64 ;;
esac

name="laqtah-${version}-linux-${arch}"
out_dir="$root/target/packaging/linux"
stage="$out_dir/$name"
tarball="$out_dir/$name.tar.gz"
epoch="${SOURCE_DATE_EPOCH:-$(git -C "$root" log -1 --format=%ct 2>/dev/null || echo 0)}"

rm -rf "$stage"
mkdir -p "$stage"
install -m 755 "$binary" "$stage/laqtah"
install -m 644 "$root/packaging/linux/laqtah.desktop" "$stage/laqtah.desktop"
install -m 644 "$root/packaging/linux/laqtah.png" "$stage/laqtah.png"
install -m 755 "$root/packaging/linux/install.sh" "$stage/install.sh"
install -m 644 "$root/packaging/linux/README.md" "$stage/README.md"
install -m 644 "$root/CHANGELOG.md" "$stage/CHANGELOG.md"

(
  cd "$stage"
  LC_ALL=C sha256sum laqtah laqtah.desktop laqtah.png install.sh README.md CHANGELOG.md > SHA256SUMS
)

mkdir -p "$out_dir"
rm -f "$tarball" "$tarball.sha256"
# Fixed metadata and ordering keep the archive reproducible for a given commit.
tar \
  --sort=name \
  --mtime="@$epoch" \
  --owner=0 \
  --group=0 \
  --numeric-owner \
  -C "$out_dir" \
  -cf - "$name" | gzip -n -9 > "$tarball"
(
  cd "$out_dir"
  sha256sum "$(basename "$tarball")" > "$(basename "$tarball").sha256"
)

echo
echo "Package:  $tarball"
echo "Checksum: $tarball.sha256"
echo "Stage:    $stage"
