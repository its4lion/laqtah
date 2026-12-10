#!/usr/bin/env bash
# Wraps a release executable in the Laqtah .deb and .rpm using nfpm.
#
#   VERSION=0.2.0 packaging/linux/package-linux.sh
#
# Set LAQTAH_BINARY to reuse a specific executable, NFPM to point at a different nfpm binary,
# and LAQTAH_MAINTAINER to replace the placeholder maintainer. Output goes to
# target/packaging/linux/ with a .sha256 sidecar for each package.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"

nfpm="${NFPM:-nfpm}"
if ! command -v "$nfpm" >/dev/null 2>&1; then
  echo "nfpm is required to build the deb and RPM packages." >&2
  echo "Install nfpm 2.48.0 or set NFPM to its path." >&2
  exit 1
fi

binary="${LAQTAH_BINARY:-$root/target/release/laqtah}"
if [ ! -x "$binary" ]; then
  echo "Missing executable: $binary" >&2
  exit 1
fi
if [ "$(head -c 4 "$binary" | od -An -tx1 | tr -d ' ')" != "7f454c46" ]; then
  echo "$binary is not a Linux ELF executable." >&2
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
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
  echo "Invalid version: $version" >&2
  exit 1
fi

# Debian and RPM order a tilde before a release and reject a hyphen in the RPM version:
# 0.1.0-dev.1 becomes 0.1.0~dev.1. The artifact filename keeps the semver spelling.
package_version="$(printf '%s' "$version" | sed -e 's/-/~/' -e 's/-/./g')"

host_arch="$(uname -m)"
case "$host_arch" in
  x86_64|amd64) package_arch=amd64; label=x64 ;;
  aarch64|arm64) package_arch=arm64; label=arm64 ;;
  *) echo "Unsupported package architecture: $host_arch" >&2; exit 1 ;;
esac

maintainer="${LAQTAH_MAINTAINER:-Laqtah maintainers <maintainers@laqtah.invalid>}"
out_dir="$root/target/packaging/linux"
stage="$(mktemp -d "${TMPDIR:-/tmp}/laqtah-package.XXXXXX")"
trap 'rm -rf "$stage"' EXIT HUP INT TERM

install -m 755 "$binary" "$stage/laqtah"
install -m 644 "$root/packaging/linux/laqtah.desktop" "$stage/laqtah.desktop"
install -m 644 "$root/packaging/linux/laqtah.png" "$stage/laqtah.png"
install -m 644 "$root/packaging/linux/README.md" "$stage/README.md"
install -m 644 "$root/CHANGELOG.md" "$stage/CHANGELOG.md"

mkdir -p "$out_dir"
for format in deb rpm; do
  target="$out_dir/laqtah-${version}-linux-${label}.${format}"
  rm -f "$target" "$target.sha256"
  (
    cd "$stage"
    LAQTAH_PACKAGE_ARCH="$package_arch" \
    LAQTAH_PACKAGE_VERSION="$package_version" \
    LAQTAH_MAINTAINER="$maintainer" \
      "$nfpm" package \
        --config "$root/packaging/linux/nfpm.yaml" \
        --packager "$format" \
        --target "$target"
  )
  (
    cd "$out_dir"
    sha256sum "$(basename "$target")" > "$(basename "$target").sha256"
  )
  echo "Package: $target"
done
