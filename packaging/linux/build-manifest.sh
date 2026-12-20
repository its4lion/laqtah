#!/usr/bin/env bash
# Writes the release manifest for one built artifact.
#
#   VERSION=0.2.0 CHANNEL=stable REPOSITORY=its4lion/laqtah \
#   RELEASE_URL=https://github.com/its4lion/laqtah/releases/download/v0.2.0/laqtah-0.2.0-linux-x86_64.tar.gz \
#   packaging/linux/build-manifest.sh
#
# Output: target/packaging/linux/laqtah-<version>-<channel>.json
#
# Stable manifests use docs/releases/<version>.md as their notes; dev manifests carry no
# bundled notes and point at dev-notes.json instead.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"

version="${VERSION:-}"
channel="${CHANNEL:-stable}"
release_url="${RELEASE_URL:-}"
repository="${REPOSITORY:-its4lion/laqtah}"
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

if [ "$channel" = "stable" ]; then
  notes_file="docs/releases/${version}.md"
  if [ ! -f "$notes_file" ]; then
    echo "Missing release notes: $notes_file" >&2
    exit 1
  fi
  notes="$(cat "$notes_file")"
  notes_url="https://github.com/${repository}/releases/tag/v${version}"
else
  notes=""
  notes_url="https://raw.githubusercontent.com/${repository}/dev-notes/dev-notes.json"
fi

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

sha256="$(sha256sum "$artifact" | cut -d' ' -f1)"
out_dir="$root/target/packaging/linux"
manifest="$out_dir/laqtah-${version}-${channel}.json"
published_at="$(date -u -d "@${SOURCE_DATE_EPOCH:-$(date +%s)}" +%Y-%m-%dT%H:%M:%SZ)"

VERSION="$version" CHANNEL="$channel" RELEASE_URL="$release_url" \
NOTES="$notes" NOTES_URL="$notes_url" SHA256="$sha256" PUBLISHED_AT="$published_at" \
MANIFEST="$manifest" python3 - <<'PY'
import json
import os
import pathlib

document = {
    "channel": os.environ["CHANNEL"],
    "version": os.environ["VERSION"],
    "url": os.environ["RELEASE_URL"],
    "notes": os.environ["NOTES"].strip(),
    "notes_url": os.environ["NOTES_URL"],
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
