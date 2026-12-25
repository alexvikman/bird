#!/usr/bin/env bash
# Builds Bird.app (the menu bar app) into app/build/. It installs nothing:
# move it to /Applications yourself if you want to use that build. Update in
# the app updates that copy; `bird self-update` in a terminal updates the one
# in /Applications.
# The app carries the bird command (Contents/Helpers/bird), which the
# installer package (pkg/build.sh) sets up from there: $BIRD_BINARY if set (the
# release workflow passes the one it built), else a release build of this
# checkout.
# Needs the Xcode command line tools and, without $BIRD_BINARY, cargo. The app
# is signed ad hoc, which is enough to run it on this Mac.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$here"

swift build -c release
bin="$(swift build -c release --show-bin-path)/BirdBar"

app="$here/build/Bird.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin" "$app/Contents/MacOS/Bird"
cp "$here/Info.plist" "$app/Contents/Info.plist"
# Keep CFBundleVersion in sync with CFBundleShortVersionString so macOS
# LaunchServices and SMAppService always recognize updated builds.
short_ver="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$app/Contents/Info.plist")"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion $short_ver" "$app/Contents/Info.plist"
# The app icon: icon-art.webp placed on the macOS icon grid by make-icon.swift.
rm -rf "$here/build/Bird.iconset"
swift "$here/make-icon.swift" "$here/icon-art.webp" "$here/build/Bird.iconset"
iconutil -c icns -o "$app/Contents/Resources/Bird.icns" "$here/build/Bird.iconset"
bird="${BIRD_BINARY:-}"
if [ -z "$bird" ]; then
  (cd "$here/.." && cargo build --release --locked)
  bird="$here/../target/release/bird"
fi
mkdir -p "$app/Contents/Helpers"
cp "$bird" "$app/Contents/Helpers/bird"
# Inside out: the app's signature covers the helper's (Hardened Runtime on both).
codesign --force --sign - --options runtime "$app/Contents/Helpers/bird"
codesign --force --sign - --options runtime "$app"
echo "built $app"
