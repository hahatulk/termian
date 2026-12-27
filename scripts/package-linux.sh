#!/usr/bin/env bash
set -euo pipefail

binary="${1:?Provide the path to the Cargo binary}"
dist="${2:?Provide an output directory}"
version="${3:?Provide a release version}"
if [[ "$(uname -s)-$(uname -m)" != Linux-x86_64 ]]; then
  echo 'Run Linux packaging on x86_64 Linux.' >&2
  exit 1
fi
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$ ]]; then
  echo 'Expected a release version without build metadata.' >&2
  exit 1
fi
root="$(cd "$(dirname "$0")/.." && pwd)"
mkdir -p "$dist"
dist="$(cd "$dist" && pwd)"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
base="termian-$version-linux-x86_64"
sources="$scratch/SOURCES"
mkdir -p "$sources"
install -m 755 "$binary" "$sources/termian"
install -m 755 "$(dirname "$binary")/termian-remote-desktop" "$sources/termian-remote-desktop"
install -m 644 "$root/scripts/termian.desktop" "$sources/termian.desktop"
install -m 644 "$root/android/res/drawable-nodpi/termian_icon_art.png" "$sources/termian.png"
install -m 644 "$root/LICENSE" "$sources/LICENSE"
desktop-file-validate "$sources/termian.desktop"

rpm_version="${version%%-*}"
if [[ "$version" == *-* ]]; then
  prerelease="${version#*-}"
  rpm_version+="~${prerelease//-/_}"
fi
rpmbuild -bb --target x86_64 --define "_topdir $scratch" \
  --define "termian_version $rpm_version" "$root/scripts/termian.spec"
rpm="$scratch/RPMS/x86_64/termian-$rpm_version-1.x86_64.rpm"
rpm -qp "$rpm"

download() {
  local name="$1" digest="$2" url="$3"
  curl --fail --silent --show-error --location --retry 2 -o "$scratch/$name" "$url"
  printf '%s  %s\n' "$digest" "$scratch/$name" | sha256sum --check
}
download linuxdeploy c20cd71e3a4e3b80c3483cef793cda3f4e990aca14014d23c544ca3ce1270b4d \
  https://github.com/linuxdeploy/linuxdeploy/releases/download/1-alpha-20251107-1/linuxdeploy-x86_64.AppImage
download appimagetool ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0 \
  https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage
download runtime-x86_64 2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d \
  https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
chmod +x "$scratch/linuxdeploy" "$scratch/appimagetool"
export APPIMAGE_EXTRACT_AND_RUN=1
appdir="$scratch/Termian.AppDir"
install -Dm644 "$sources/LICENSE" "$appdir/usr/share/licenses/termian/LICENSE"
"$scratch/linuxdeploy" --appdir "$appdir" --executable "$sources/termian" \
  --executable "$sources/termian-remote-desktop" --desktop-file "$sources/termian.desktop" \
  --icon-file "$sources/termian.png"
ARCH=x86_64 "$scratch/appimagetool" --no-appstream --runtime-file "$scratch/runtime-x86_64" \
  "$appdir" "$scratch/$base.AppImage"
"$scratch/$base.AppImage" --appimage-offset

mv "$rpm" "$dist/$base.rpm"
mv "$scratch/$base.AppImage" "$dist/"
