#!/usr/bin/env bash
# plan.sh: decides what this run builds and where it publishes, from the event
# and the ref alone, and writes the plan to $GITHUB_OUTPUT.
#
#   dev    every push to dev (or a workflow dispatch from dev with channel dev):
#          0.0.0-dev-<run number> as a GitHub pre-release, never Latest.
#   check  a dispatch from dev: builds, signs (if a key exists) and verifies
#          the same dev build, but publishes nothing and creates no tag.
#   stable a dispatch from dev: the crate version from Cargo.toml, with the
#          release notes required at docs/releases/<version>.md. Tags never
#          trigger anything; the publish job creates the tag after the build,
#          verification and signing succeed.
set -euo pipefail

die() {
  echo "error: $*" >&2
  exit 1
}

repository="${GITHUB_REPOSITORY:?Set GITHUB_REPOSITORY}"
[ -n "${SHA:-}" ] && [ "$SHA" = "${GITHUB_SHA:-}" ] || die "The checked-out commit $SHA is not this run's commit ${GITHUB_SHA:-}."

base=$(python3 - <<'PY'
import pathlib, re, sys

def package_version(path):
    text = path.read_text(encoding="utf-8")
    match = re.search(r'(?ms)^\[package\]\s*$.*?^version\s*=\s*"([^"]+)"', text)
    if not match:
        raise SystemExit(f"{path} has no package version")
    return match.group(1)

root = pathlib.Path(".")
base = package_version(root / "crates/laqtah-cli/Cargo.toml")
for manifest in sorted((root / "crates").glob("*/Cargo.toml")):
    version = package_version(manifest)
    if version != base:
        raise SystemExit(
            f"{manifest} is {version}, but laqtah-cli is {base}; bump every crate with scripts/set-version.sh"
        )
print(base)
PY
)
[[ "$base" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die "Releases need an X.Y.Z crate version, not $base."

channel="${CHANNEL:?Set CHANNEL}"
case "$channel" in
  stable)
    [ "${EVENT:-}" = workflow_dispatch ] && [ "${REF_NAME:-}" = dev ] || die "Stable releases are dispatched from dev."
    tag="v$base"
    refs=$(gh api "repos/$repository/git/matching-refs/tags/$tag" --jq '.[].ref' 2>/dev/null || true)
    if grep -Fxq "refs/tags/$tag" <<< "$refs"; then
      die "Laqtah $base is already tagged $tag; raise the version in Cargo.toml on dev first."
    fi
    [ -f "docs/releases/$base.md" ] || die "Add release notes at docs/releases/$base.md first."
    version="$base"
    prerelease=false
    publish=true
    notes_url="https://github.com/$repository/releases/tag/$tag"
    ;;
  dev | check)
    [ "${REF_NAME:-}" = dev ] || die "The $channel channel runs from dev, not ${REF_NAME:-}."
    [ "${EVENT:-}" = workflow_dispatch ] || [ "${EVENT:-}" = push ] || die "Unknown event ${EVENT:-}."
    version="0.0.0-dev-${GITHUB_RUN_NUMBER:?}"
    tag="v$version"
    prerelease=true
    if [ "$channel" = check ]; then
      [ "${EVENT:-}" = workflow_dispatch ] || die "The check channel is workflow_dispatch only."
      publish=false
      notes_url="https://github.com/$repository/commit/$SHA"
    else
      [ "${EVENT:-}" = workflow_dispatch ] || [ "${EVENT:-}" = push ] || die "Unknown event ${EVENT:-}."
      publish=true
      notes_url="https://raw.githubusercontent.com/$repository/dev-notes/dev-notes.json"
    fi
    ;;
  *)
    die "Unknown channel $channel."
    ;;
esac

{
  echo "version=$version"
  echo "channel=$channel"
  echo "tag=$tag"
  echo "prerelease=$prerelease"
  echo "publish=$publish"
  echo "notes-url=$notes_url"
} >> "$GITHUB_OUTPUT"
echo "Releasing $version ($channel) from $SHA as $tag (publish=$publish)." >> "${GITHUB_STEP_SUMMARY:-/dev/null}"
