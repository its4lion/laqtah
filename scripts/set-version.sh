#!/usr/bin/env bash
# Rewrites every workspace package version before a release build.
#
#   scripts/set-version.sh 0.2.0
#   scripts/set-version.sh 0.2.0-dev.3
#
# The working tree is changed; commit the version change separately if the release needs it.
# Cargo.lock is refreshed without compiling.
set -euo pipefail

version="${1:-}"
if [ -z "$version" ]; then
  echo "Usage: scripts/set-version.sh <version>" >&2
  exit 1
fi

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

python3 - "$root" "$version" <<'PY'
import pathlib
import re
import sys

root = pathlib.Path(sys.argv[1])
version = sys.argv[2]
if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?", version):
    raise SystemExit(f"Invalid version: {version}")

pattern = re.compile(r'(?ms)(^\[package\]\s*$.*?^version\s*=\s*")[^"]+(")')
changed = []
for manifest in [root / "Cargo.toml", *sorted((root / "crates").glob("*/Cargo.toml"))]:
    text = manifest.read_text(encoding="utf-8")
    updated, count = pattern.subn(rf"\g<1>{version}\g<2>", text, count=1)
    if count:
        manifest.write_text(updated, encoding="utf-8")
        changed.append(str(manifest.relative_to(root)))

if not changed:
    raise SystemExit("No workspace package versions were found")
print(f"Set {version} in {', '.join(changed)}")
PY

cargo metadata --format-version 1 --no-deps >/dev/null
