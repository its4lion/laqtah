#!/usr/bin/env bash
# Builds the dev channel's notes from commits since the previous dev build.
#
#   VERSION=0.2.0-dev.3 scripts/dev-notes.sh
#
# Optional:
#   BASE=<commit>       previous build; otherwise the newest dev tag or NOTES_FILE entry
#   HEAD=<commit>       defaults to HEAD
#   OUT=<path>          defaults to target/dev-notes.json
#   NOTES_FILE=<path>   existing history to merge into
#   REPOSITORY=owner/repo
set -euo pipefail

version="${VERSION:-}"
if [ -z "$version" ]; then
  echo "VERSION is required." >&2
  exit 1
fi
head="${HEAD:-HEAD}"
out="${OUT:-target/dev-notes.json}"
notes_file="${NOTES_FILE:-}"
repository="${REPOSITORY:-its4lion/laqtah}"

base="${BASE:-}"
if [ -z "$base" ] && [ -n "$notes_file" ] && [ -f "$notes_file" ]; then
  base="$(python3 - "$notes_file" <<'PY'
import json, sys
try:
    data = json.load(open(sys.argv[1]))
    builds = data.get("builds") or []
    print(builds[0].get("commit", "") if builds else "")
except Exception:
    print("")
PY
)"
fi
if [ -z "$base" ]; then
  base="$(git describe --tags --abbrev=0 --match 'v*-dev.*' 2>/dev/null || true)"
fi

work="$(mktemp -d "${TMPDIR:-/tmp}/laqtah-dev-notes.XXXXXX")"
trap 'rm -rf "$work"' EXIT HUP INT TERM

# Paths that can change the app users run. Tests, docs and CI are not user-facing.
app_path='^(crates/|packaging/|scripts/|Cargo\.toml$|Cargo\.lock$|CHANGELOG\.md$|docs/releases/)'
test_path='(^tests/|/tests/|_tests\.rs$|/goldens/)'
internal='^(fix\(ci\)|(ci|chore|test|tests|refactor|docs|build|style|release)(\([^)]*\))?!?:|merge |release prep|release:)'

if [ -n "$base" ]; then
  range=("$base..$head")
else
  echo "No previous dev build found; listing the last 20 commits." >&2
  range=(-20 "$head")
fi

: > "$work/items.tsv"
while IFS=$'\t' read -r sha subject; do
  shopt -s nocasematch
  if [[ "$subject" =~ $internal ]]; then
    shopt -u nocasematch
    continue
  fi
  shopt -u nocasematch
  files="$(git diff-tree --no-commit-id --name-only -r "$sha")"
  if ! grep -E "$app_path" <<< "$files" | grep -vE "$test_path" >/dev/null; then
    continue
  fi
  pr=""
  title="$subject"
  while [[ "$title" =~ ^(.*[^[:space:]])[[:space:]]+\(#([0-9]{1,7})\)$ ]]; do
    title="${BASH_REMATCH[1]}"
    [ -n "$pr" ] || pr="${BASH_REMATCH[2]}"
  done
  if [[ "$title" =~ ^[a-z]+(\([^\)]*\))?!?:[[:space:]]+(.+)$ ]]; then
    title="${BASH_REMATCH[2]}"
  fi
  title="$(printf '%s' "$title" | tr -d '\000-\037' | cut -c1-200)"
  [ -z "$title" ] && continue
  title="$(printf '%s' "${title:0:1}" | tr '[:lower:]' '[:upper:]')${title:1}"
  if [ -n "$pr" ]; then
    url="https://github.com/${repository}/pull/${pr}"
  else
    url="https://github.com/${repository}/commit/${sha}"
  fi
  printf '%s\t%s\n' "$title" "$url" >> "$work/items.tsv"
done < <(git log --no-merges --format='%H%x09%s' "${range[@]}")

mkdir -p "$(dirname "$out")"
VERSION="$version" HEAD_SHA="$(git rev-parse "$head")" NOTES_FILE="$notes_file" \
OUT="$out" ITEMS="$work/items.tsv" python3 - <<'PY'
import datetime
import json
import os
import pathlib

items = []
seen = set()
for line in pathlib.Path(os.environ["ITEMS"]).read_text(encoding="utf-8").splitlines():
    if "\t" not in line:
        continue
    title, url = line.split("\t", 1)
    if title in seen:
        continue
    seen.add(title)
    items.append({"title": title, "url": url})
    if len(items) >= 40:
        break

build = {
    "version": os.environ["VERSION"],
    "commit": os.environ["HEAD_SHA"],
    "published_at": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    "items": items,
}

builds = []
notes_file = os.environ.get("NOTES_FILE", "")
if notes_file and pathlib.Path(notes_file).is_file():
    try:
        previous = json.loads(pathlib.Path(notes_file).read_text(encoding="utf-8"))
        builds = [
            entry for entry in previous.get("builds", [])
            if entry.get("version") != build["version"]
        ]
    except Exception:
        builds = []
builds.insert(0, build)
builds = builds[:40]
document = {"schema": 1, "builds": builds}
pathlib.Path(os.environ["OUT"]).write_text(
    json.dumps(document, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
)
print(f"{len(items)} changes -> {os.environ['OUT']}")
PY
