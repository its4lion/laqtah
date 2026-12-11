#!/usr/bin/env bash
# Writes the GitHub-hosted update feed for one release.
#
#   VERSION=0.2.0 CHANNEL=stable TAG=v0.2.0 \
#   REPOSITORY=its4lion/laqtah ARTIFACT_DIR=... FEED_DIR=... \
#   packaging/linux/publish-feed.sh
#
# The feed branch contains release.json (both channels) plus stable.json and dev.json.
set -euo pipefail

version="${VERSION:-}"
channel="${CHANNEL:-}"
tag="${TAG:-}"
repository="${REPOSITORY:-its4lion/laqtah}"
artifact_dir="${ARTIFACT_DIR:-target/packaging/linux}"
feed_dir="${FEED_DIR:-feed}"
if [ -z "$version" ] || [ -z "$channel" ] || [ -z "$tag" ]; then
  echo "VERSION, CHANNEL and TAG are required." >&2
  exit 1
fi
case "$channel" in
  stable|dev) ;;
  *) echo "CHANNEL must be stable or dev." >&2; exit 1 ;;
esac

arch="$(uname -m)"
case "$arch" in
  amd64) arch=x86_64 ;;
  arm64) arch=aarch64 ;;
esac
tarball="$artifact_dir/laqtah-${version}-linux-${arch}.tar.gz"
manifest="$artifact_dir/laqtah-${version}-${channel}.json"
if [ ! -f "$tarball" ] || [ ! -f "$manifest" ]; then
  echo "Missing release artifacts in $artifact_dir." >&2
  exit 1
fi

mkdir -p "$feed_dir"
if [ ! -f "$feed_dir/release.json" ]; then
  printf '{"releases":{}}\n' > "$feed_dir/release.json"
fi

VERSION="$version" CHANNEL="$channel" TAG="$tag" REPOSITORY="$repository" \
TARBALL="$tarball" MANIFEST="$manifest" FEED="$feed_dir/release.json" \
FEED_DIR="$feed_dir" python3 - <<'PY'
import hashlib
import json
import os
import pathlib

tarball = pathlib.Path(os.environ["TARBALL"])
manifest_path = pathlib.Path(os.environ["MANIFEST"])
feed_path = pathlib.Path(os.environ["FEED"])
feed_dir = pathlib.Path(os.environ["FEED_DIR"])
channel = os.environ["CHANNEL"]
tag = os.environ["TAG"]
repository = os.environ["REPOSITORY"]

digest = hashlib.sha256(tarball.read_bytes()).hexdigest()
entry = json.loads(manifest_path.read_text())
entry["channel"] = channel
entry["sha256"] = digest
entry["url"] = (
    f"https://github.com/{repository}/releases/download/{tag}/{tarball.name}"
)
if channel == "dev":
    entry["notes_url"] = (
        f"https://raw.githubusercontent.com/{repository}/feed/dev-notes.json"
    )
else:
    entry["notes_url"] = f"https://github.com/{repository}/releases/tag/{tag}"

feed = json.loads(feed_path.read_text())
feed.setdefault("releases", {})[channel] = entry
feed_path.write_text(json.dumps(feed, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
(feed_dir / f"{channel}.json").write_text(
    json.dumps(entry, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
)
PY

echo "Feed: ${feed_dir}/release.json"
echo "Channel: ${feed_dir}/${channel}.json"
