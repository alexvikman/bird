#!/usr/bin/env bash
# Builds Bird's installer package: `build.sh [Bird.app] [out.pkg]`, by default
# from app/build/Bird.app (run ../build.sh first) into
# app/build/Bird-<version>.pkg. Opening the package puts Bird.app in
# /Applications and sets Bird up (scripts/postinstall), so it is the one
# download a Mac needs. Uses only pkgbuild and productbuild, which come with
# macOS. The package is not signed: that takes a Developer ID.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
app="${1:-$here/../build/Bird.app}"
version="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$app/Contents/Info.plist")"
out="${2:-$here/../build/Bird-$version.pkg}"

# The app must carry the bird it installs, for the same processors.
archs="$(lipo -archs "$app/Contents/MacOS/Bird" | xargs -n1 | sort | xargs)"
helper="$(lipo -archs "$app/Contents/Helpers/bird" | xargs -n1 | sort | xargs)"
[ "$archs" = "$helper" ] || { echo "Bird.app is for $archs but its bird for $helper" >&2; exit 1; }

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/root/Applications"
ditto --noqtn "$app" "$work/root/Applications/Bird.app"

# Always into /Applications: left to itself the installer puts the app
# wherever it finds another Bird.app (a build in a checkout, say), and skips
# it when that one is not older.
pkgbuild --analyze --root "$work/root" "$work/component.plist" >/dev/null
plutil -replace 0.BundleIsRelocatable -bool NO "$work/component.plist"
plutil -replace 0.BundleIsVersionChecked -bool NO "$work/component.plist"
# The script runs bird as root, and only the one in this package: it gets
# that one's checksum.
sum="$(shasum -a 256 "$work/root/Applications/Bird.app/Contents/Helpers/bird" | cut -d' ' -f1)"
mkdir "$work/scripts"
sed "s/@BIRD_SHA256@/$sum/" "$here/scripts/postinstall" > "$work/scripts/postinstall"
chmod 755 "$work/scripts/postinstall"
pkgbuild --root "$work/root" --component-plist "$work/component.plist" \
  --identifier dev.bird.pkg --version "$version" --install-location / \
  --scripts "$work/scripts" "$work/bird.pkg" >/dev/null

# hostArchitectures: without arm64 there, the installer asks for Rosetta.
sed -e "s/@VERSION@/$version/g" -e "s/@ARCHS@/${archs// /,}/" \
  "$here/distribution.xml" > "$work/distribution.xml"
productbuild --distribution "$work/distribution.xml" --package-path "$work" \
  --resources "$here/resources" "$out" >/dev/null
echo "built $out"
