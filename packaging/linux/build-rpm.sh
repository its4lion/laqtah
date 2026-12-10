#!/usr/bin/env bash
# Builds the RPM package from the release tarball.
#
#   packaging/linux/build-rpm.sh
#
# Output: target/packaging/linux/laqtah-<version>-1.<arch>.rpm
#         target/packaging/linux/laqtah-<version>-1.<arch>.rpm.sha256
#
# rpmbuild is required. Set SKIP_BUILD=1 to reuse an existing release binary and tarball,
# and VERSION to override the version read from the laqtah-cli package.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"

if ! command -v rpmbuild >/dev/null 2>&1; then
  echo "rpmbuild is required to build the RPM package." >&2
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

arch="$(uname -m)"
case "$arch" in
  amd64) arch=x86_64 ;;
  arm64) arch=aarch64 ;;
esac

out_dir="$root/target/packaging/linux"
tarball="$out_dir/laqtah-${version}-linux-${arch}.tar.gz"
if [ ! -f "$tarball" ]; then
  if [ "${SKIP_BUILD:-0}" = "1" ]; then
    echo "Missing $tarball; run packaging/linux/build-package.sh first." >&2
    exit 1
  fi
  packaging/linux/build-package.sh
fi

topdir="$out_dir/rpmbuild"
rm -rf "$topdir"
mkdir -p "$topdir"/{BUILD,BUILDROOT,RPMS,SOURCES,SPECS,SRPMS}
cp "$tarball" "$topdir/SOURCES/"

rpmbuild -bb \
  --define "_topdir $topdir" \
  --define "laqtah_version $version" \
  --define "_arch $arch" \
  "$root/packaging/linux/laqtah.spec" >/dev/null

rpm_file="$(find "$topdir/RPMS" -type f -name '*.rpm' -print -quit)"
if [ -z "$rpm_file" ]; then
  echo "rpmbuild produced no RPM." >&2
  exit 1
fi
cp "$rpm_file" "$out_dir/"
rpm_name="$(basename "$rpm_file")"
(
  cd "$out_dir"
  sha256sum "$rpm_name" > "$rpm_name.sha256"
)

echo
echo "Package:  $out_dir/$rpm_name"
echo "Checksum: $out_dir/$rpm_name.sha256"
