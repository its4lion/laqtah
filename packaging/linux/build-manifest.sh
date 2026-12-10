#!/usr/bin/env bash
# Writes the release feed manifest for one built artifact.
#
#   VERSION=0.2.0 CHANNEL=stable \
#   RELEASE_URL=https://github.com/its4lion/laqtah/releases/download/v0.2.0/laqtah-0.2.0-linux-x86_64.tar.gz \
#   packaging/linux/build-manifest.sh
#
# Output: target/packaging/linux/laqtah-<version>-<channel>.json
#
# The manifest is a single-release document. A feed may also publish a `releases` object with
# one entry per channel; the updater accepts both forms.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"

version="${VERSION:-}"
channel="${CHANNEL:-stable}"
release_url="${RELEASE_URL:-}"
if [ -z "$version" ]; then
  echo "VERSION is required." >&2
  exit 1
fi
case "$channel" in
  stable|dev) ;;
  *) echo "CHANNEL must be stable or dev." >&2; exit 1 ;;
esac
if [ -z "$release_url" ]; then
  echo "RELEASE_URL is required." >&2
  exit 1
fi
case "$release_url" in
  https://*) ;;
  *) echo "RELEASE_URL must start with https://." >&2; exit 1 ;;
esac

arch="$(uname -m)"
case "$arch" in
  amd64) arch=x86_64 ;;
  arm64) arch=aarch64 ;;
esac
artifact="${ARTIFACT:-$root/target/packaging/linux/laqtah-${version}-linux-${arch}.tar.gz}"
if [ ! -f "$artifact" ]; then
  echo "Missing artifact: $artifact" >&2
  exit 1
fi
if ! command -v python3 >/dev/null 2>&1; then
  echo "python3 is required to write the manifest." >&2
  exit 1
fi

if [ "$channel" = "dev" ]; then
  heading="Unreleased"
else
  heading="$version"
fi
notes="$(awk -v wanted="$heading" '
  /^## / {
    if (inside) exit
    line = $0
    sub(/^## +/, "", line)
    name = line
    if (name ~ /^\[/) {
      sub(/^\[/, "", name)
      sub(/\].*$/, "", name)
    } else {
      sub(/ - .*$/, "", name)
    }
    if (name == wanted) inside = 1
    next
  }
  inside { print }
' CHANGELOG.md | sed -e 's/[[:space:]]*$//' | sed -e '/./,$!d' | tac | sed -e '/./,$!d' | tac)"

sha256="$(sha256sum "$artifact" | cut -d' ' -f1)"
out_dir="$root/target/packaging/linux"
manifest="$out_dir/laqtah-${version}-${channel}.json"
published_at="$(date -u -d "@${SOURCE_DATE_EPOCH:-$(date +%s)}" +%Y-%m-%dT%H:%M:%SZ)"

VERSION="$version" CHANNEL="$channel" RELEASE_URL="$release_url" \
NOTES="$notes" SHA256="$sha256" PUBLISHED_AT="$published_at" MANIFEST="$manifest" \
python3 - <<'PY'
import json
import os
import pathlib

document = {
    "channel": os.environ["CHANNEL"],
    "version": os.environ["VERSION"],
    "url": os.environ["RELEASE_URL"],
    "notes": os.environ["NOTES"].strip(),
    "published_at": os.environ["PUBLISHED_AT"],
    "sha256": os.environ["SHA256"],
}
path = pathlib.Path(os.environ["MANIFEST"])
path.write_text(json.dumps(document, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
PY

echo
echo "Manifest: $manifest"
echo "Artifact: $artifact"
echo "SHA-256:  $sha256"
