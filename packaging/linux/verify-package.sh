#!/usr/bin/env bash
# Verifies one packaged artifact and its checksum sidecar.
#
#   packaging/linux/verify-package.sh target/packaging/linux/laqtah-0.1.0-linux-x86_64.tar.gz
#
# The script is read-only outside its temporary directory and never installs anything.
set -euo pipefail

artifact="${1:-}"
if [ -z "$artifact" ] || [ ! -f "$artifact" ]; then
  echo "Usage: packaging/linux/verify-package.sh <artifact>" >&2
  exit 1
fi
artifact="$(realpath "$artifact")"
case "$artifact" in
  *.tar.gz|*.deb|*.rpm) ;;
  *) echo "Supported artifacts: .tar.gz, .deb, .rpm" >&2; exit 1 ;;
esac

sha_file="$artifact.sha256"
if [ ! -f "$sha_file" ]; then
  echo "Missing checksum sidecar: $sha_file" >&2
  exit 1
fi
(
  cd "$(dirname "$artifact")"
  sha256sum -c "$(basename "$sha_file")"
)

tmp="$(mktemp -d "${TMPDIR:-/tmp}/laqtah-verify.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

case "$artifact" in
  *.tar.gz)
    tar -xzf "$artifact" -C "$tmp"
    stage="$(find "$tmp" -mindepth 1 -maxdepth 1 -type d -print -quit)"
    if [ -z "$stage" ]; then
      echo "The tarball has no top-level directory." >&2
      exit 1
    fi
    (
      cd "$stage"
      sha256sum -c SHA256SUMS
    )
    for required in laqtah laqtah.desktop laqtah.png install.sh README.md CHANGELOG.md SHA256SUMS; do
      if [ ! -e "$stage/$required" ]; then
        echo "The tarball is missing $required." >&2
        exit 1
      fi
    done
    "$stage/laqtah" --version
    ;;
  *.deb)
    if ! command -v dpkg-deb >/dev/null 2>&1; then
      echo "dpkg-deb is required to inspect a Debian package." >&2
      exit 1
    fi
    dpkg-deb --info "$artifact" >/dev/null
    # Do not use `grep -q`: it closes the pipe after the first match, and with
    # pipefail dpkg-deb's tar subprocess then fails with a write error.
    dpkg-deb --contents "$artifact" | grep -F './usr/bin/laqtah' >/dev/null
    ;;
  *.rpm)
    if ! command -v rpm >/dev/null 2>&1; then
      echo "rpm is required to inspect an RPM package." >&2
      exit 1
    fi
    rpm -qip "$artifact" >/dev/null
    rpm -qlp "$artifact" | grep -F '/usr/bin/laqtah' >/dev/null
    ;;
esac

echo "Verified: $artifact"
