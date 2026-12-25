#!/usr/bin/env bash
# Joins two builds of Bird.app, one per processor, into one that runs on
# both: `universal.sh <arm64 Bird.app> <x86_64 Bird.app> <out Bird.app>`.
# The release's installer package is built from it, so there is one package
# for every Mac.
set -euo pipefail

arm="$1" intel="$2" out="$3"
rm -rf "$out"
mkdir -p "$(dirname "$out")"
ditto --noqtn "$arm" "$out"
for binary in Contents/MacOS/Bird Contents/Helpers/bird; do
  lipo -create "$arm/$binary" "$intel/$binary" -output "$out/$binary"
done
# Signed again, inside out: the joined binaries are new files.
codesign --force --sign - --options runtime "$out/Contents/Helpers/bird"
codesign --force --sign - --options runtime "$out"
echo "built $out"
