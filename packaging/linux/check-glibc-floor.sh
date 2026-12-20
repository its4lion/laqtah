#!/usr/bin/env bash
# Fails when a Linux binary needs a newer glibc than the release floor.
#
#   packaging/linux/check-glibc-floor.sh target/release/laqtah 2.36
set -euo pipefail

binary="${1:-}"
maximum="${2:-2.36}"
if [ -z "$binary" ] || [ ! -f "$binary" ]; then
  echo "Usage: packaging/linux/check-glibc-floor.sh <binary> [maximum]" >&2
  exit 1
fi
if ! command -v objdump >/dev/null 2>&1; then
  echo "objdump is required to inspect the glibc floor." >&2
  exit 1
fi

highest="$(objdump -T "$binary" | grep -o 'GLIBC_[0-9.]*' | sed 's/^GLIBC_//' | sort -V | tail -1 || true)"
if [ -z "$highest" ]; then
  echo "No versioned glibc symbols found in $binary"
  exit 0
fi
if [ "$(printf '%s\n%s\n' "$maximum" "$highest" | sort -V | tail -1)" != "$maximum" ]; then
  echo "GLIBC floor $highest exceeds the supported $maximum in $binary" >&2
  exit 1
fi
echo "GLIBC floor $highest <= $maximum"
