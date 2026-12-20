#!/usr/bin/env bash
# Builds the dev channel's notes with the new build on top: the first-parent
# commits since the previous dev build, from their titles, skipping CI fixes,
# docs, tests and internal-only changes.
#
#   release-dev-notes.sh <version> <commit> <out>
#
# The previous build is the newest entry in the published dev-notes.json;
# before there are any, the commit lists itself. The release workflow runs
# this without secrets, then validates and publishes the result on the
# one-commit dev-notes branch.
set -euo pipefail

version=${1:?Usage: release-dev-notes.sh <version> <commit> <out>}
commit=${2:?Usage: release-dev-notes.sh <version> <commit> <out>}
out=${3:?Usage: release-dev-notes.sh <version> <commit> <out>}

repository="${GITHUB_REPOSITORY:-its4lion/laqtah}"
notes_url="${LAQTAH_DEV_NOTES_URL:-https://raw.githubusercontent.com/${repository}/dev-notes/dev-notes.json}"
max_builds=40
max_items=40
max_bytes=200000

work=$(mktemp -d "${TMPDIR:-/tmp}/laqtah-dev-notes.XXXXXX")
trap 'rm -rf "$work"' EXIT HUP INT TERM

status=$(curl --silent --show-error --location --proto =https --max-time 60 \
  --output "$work/previous.json" --write-out '%{http_code}' "$notes_url" || true)
case "$status" in
  200)
    jq -e '.schema == 1 and (.builds | type) == "array"' "$work/previous.json" > /dev/null \
      || { echo "The published dev notes are not valid JSON." >&2; exit 1; }
    ;;
  404) echo '{"schema": 1, "builds": []}' > "$work/previous.json" ;;
  *) echo "Could not read $notes_url (HTTP ${status:-none})." >&2; exit 1 ;;
esac

previous=$(jq -r --arg version "$version" \
  '[.builds[] | select(.version != $version)][0].commit // empty' "$work/previous.json")
if [ -n "$previous" ] && git merge-base --is-ancestor "$previous" "$commit" 2> /dev/null; then
  range=("$previous..$commit")
else
  echo "No earlier dev build in this history; listing $commit alone." >&2
  range=(-1 "$commit")
fi

# Paths that can change the app users run. Docs, CI and tests are not user-facing.
app_path='^(crates/|packaging/|scripts/|Cargo\.toml$|Cargo\.lock$|flake\.nix$)'
test_path='(^tests/|/tests/|_tests\.rs$|/goldens/)'
internal='^(fix\(ci\)|(ci|chore|test|tests|refactor|docs|build|style|release)(\([^)]*\))?!?:|release prep|release:|merge |initial commit|fold |extract |update (feature )?docs|goldens|bump rune|roll in|add code-shape)'

: > "$work/items.jsonl"
while IFS=$'\t' read -r sha subject; do
  shopt -s nocasematch
  if [[ "$subject" =~ $internal ]]; then shopt -u nocasematch; continue; fi
  shopt -u nocasematch
  files="$(git diff-tree --no-commit-id --name-only -r "$sha")"
  if ! grep -E "$app_path" <<< "$files" | grep -vE "$test_path" > /dev/null; then
    continue
  fi
  pr=""
  title=$subject
  while [[ "$title" =~ ^(.*[^[:space:]])[[:space:]]+\(#([0-9]{1,7})\)$ ]]; do
    title=${BASH_REMATCH[1]}
    [ -n "$pr" ] || pr=${BASH_REMATCH[2]}
  done
  if [[ "$title" =~ ^[a-z]+(\([^\)]*\))?!?:[[:space:]]+(.+)$ ]]; then
    title=${BASH_REMATCH[2]}
  fi
  if [ -n "$pr" ]; then
    url="https://github.com/${repository}/pull/${pr}"
  else
    url="https://github.com/${repository}/commit/${sha}"
  fi
  jq -nc --arg title "$title" --arg url "$url" '
    ($title | explode | map(select(. >= 32 and (. < 127 or . > 159))) | implode) as $clean
    | (($clean[:1] | ascii_upcase) + $clean[1:200]) as $title
    | select($title | length > 0)
    | {title: $title, url: $url}' >> "$work/items.jsonl"
done < <(git log --first-parent --format='%H%x09%s' "${range[@]}")

jq -s --arg version "$version" --arg commit "$commit" --argjson max "$max_items" \
  --arg at "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
  '{version: $version, commit: $commit, published_at: $at, items: .[:$max]}' \
  "$work/items.jsonl" > "$work/build.json"
jq --slurpfile build "$work/build.json" --argjson max "$max_builds" \
  '{schema: 1, builds: ($build + [.builds[] | select(.version != $build[0].version)])[:$max]}' \
  "$work/previous.json" > "$out"
while [ "$(wc -c < "$out")" -gt "$max_bytes" ]; do
  jq '.builds |= .[:-1]' "$out" > "$work/trimmed.json"
  mv "$work/trimmed.json" "$out"
done
echo "Dev notes for $version: $(jq '.builds[0].items | length' "$out") changes since ${previous:-nothing}."
