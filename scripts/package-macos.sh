#!/usr/bin/env bash
set -euo pipefail

binary="${1:?Provide the path to the Cargo binary}"
dist="${2:?Provide an output directory}"
version="${3:?Provide a release version}"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$ ]]
bundle_version="${version%%-*}"
root="$(cd "$(dirname "$0")/.." && pwd)"
identity="${APPLE_SIGNING_IDENTITY:--}"
vpn="${APPLE_VPN_PROVISION_PROFILE:-}"
if [[ -n "$vpn${APPLE_APP_PROVISION_PROFILE:-}" ]]; then
  if [[ -z "$vpn" || -z "${APPLE_APP_PROVISION_PROFILE:-}" || "$identity" == "-" ]]; then
    echo "Termian VPN requires Developer ID signing and both APPLE_APP_PROVISION_PROFILE and APPLE_VPN_PROVISION_PROFILE." >&2
    exit 1
  fi
fi
mkdir -p "$dist"
dist="$(cd "$dist" && pwd)"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
app="$scratch/bundle/termian.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 755 "$binary" "$app/Contents/MacOS/termian"
install -m 755 "$(dirname "$binary")/termian-remote-desktop" "$app/Contents/MacOS/termian-remote-desktop"
viewer="$app/Contents/MacOS/termian-remote-desktop"
frameworks="$app/Contents/Frameworks"
mkdir -p "$frameworks"
kerberos="$(brew --prefix krb5)"
for lib in krb5 k5crypto com_err krb5support; do
  install -m 755 "$kerberos/lib/lib$lib.dylib" "$frameworks/lib$lib.dylib"
  install_name_tool -id "@loader_path/lib$lib.dylib" "$frameworks/lib$lib.dylib"
done
cp "$kerberos/NOTICE" "$app/Contents/Resources/Kerberos-NOTICE"
for item in "$viewer" "$frameworks"/*.dylib; do
  while read -r dep; do
    name="${dep##*/}"
    name="${name%%.*}.dylib"
    [[ -f "$frameworks/$name" ]] || continue
    install_name_tool -change "$dep" "@loader_path/../Frameworks/$name" "$item"
  done < <(otool -L "$item" | awk '/^\t\// && !/\/System\/|\/usr\/lib\// {print $1}')
done
cp "$root/assets/app/icon.icns" "$app/Contents/Resources/"
cp "$root/assets/app/Info.plist" "$app/Contents/Info.plist"
plutil -insert CFBundleShortVersionString -string "$bundle_version" "$app/Contents/Info.plist"
plutil -insert CFBundleVersion -string "$bundle_version" "$app/Contents/Info.plist"
plutil -insert LSMinimumSystemVersion -string "${MACOSX_DEPLOYMENT_TARGET:-11.0}" "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"

if [[ "$identity" != "-" ]]; then
  for name in APPLE_ID APPLE_PASSWORD APPLE_TEAM_ID; do
    [[ -n "${!name:-}" ]] || { echo "Missing $name for notarization"; exit 1; }
  done
  sign=(--options runtime --timestamp)
  if [[ -n "${APPLE_KEYCHAIN:-}" ]]; then sign+=(--keychain "$APPLE_KEYCHAIN"); fi
  codesign --force --sign "$identity" "${sign[@]}" "$frameworks"/*.dylib
  codesign --force --sign "$identity" "${sign[@]}" "$viewer"
  if [[ -n "$vpn" ]]; then
    extension="$app/Contents/Library/SystemExtensions/app.termian.desktop.vpn.systemextension"
    mkdir -p "$extension/Contents/MacOS"
    install -m 755 "$(dirname "$binary")/termian-vpn" "$extension/Contents/MacOS/termian-vpn"
    python3 "$root/scripts/package-vpn.py" "$app" "$extension" "$scratch"
    codesign --force --sign "$identity" "${sign[@]}" --entitlements "$scratch/vpn.entitlements" "$extension"
    codesign --force --sign "$identity" "${sign[@]}" --entitlements "$scratch/app.entitlements" "$app"
  else
    codesign --force --sign "$identity" "${sign[@]}" "$app"
  fi
  codesign --verify --deep --strict "$app"
  ditto -c -k --keepParent "$app" "$scratch/termian.zip"
  xcrun notarytool submit "$scratch/termian.zip" --wait --apple-id "$APPLE_ID" --password "$APPLE_PASSWORD" --team-id "$APPLE_TEAM_ID"
  xcrun stapler staple "$app"
  spctl --assess --type execute --verbose "$app"
else
  codesign --force --sign - "$frameworks"/*.dylib
  codesign --force --sign - "$viewer"
  codesign --force --sign - "$app"
fi
codesign --verify --deep --strict --verbose=2 "$app"

base="termian-$version-mac-arm64"
image="$scratch/$base.dmg"
bundle_kib="$(du -Ask "$scratch/bundle" | cut -f1)"
image_kib="$((bundle_kib + 32768))"
for attempt in 1 2 3; do
  if hdiutil create -ov -volname Termian -srcfolder "$scratch/bundle" -size "${image_kib}k" -format UDZO "$image" >"$scratch/dmg.log" 2>&1; then break; fi
  cat "$scratch/dmg.log"
  if [[ "$attempt" == "3" ]] || ! grep -qi 'resource busy' "$scratch/dmg.log"; then exit 1; fi
  sleep "$((attempt * 5))"
done
if [[ "$identity" != "-" ]]; then
  codesign --force --sign "$identity" "${sign[@]}" "$image"
  xcrun notarytool submit "$image" --wait --apple-id "$APPLE_ID" --password "$APPLE_PASSWORD" --team-id "$APPLE_TEAM_ID"
  xcrun stapler staple "$image"
fi
hdiutil verify "$image"
COPYFILE_DISABLE=1 tar -czf "$scratch/$base.app.tar.gz" -C "$scratch/bundle" termian.app
mv "$image" "$scratch/$base.app.tar.gz" "$dist/"
