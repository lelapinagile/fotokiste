#!/bin/sh
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Build Fotokiste.app for the Mac you are on: sh packaging/mac-app.sh
# With "universal" as argument it runs on Apple Silicon and Intel.
set -eu
cd "$(dirname "$0")/.."
export MACOSX_DEPLOYMENT_TARGET=11.0
app=Fotokiste.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
if [ "${1:-}" = universal ]; then
  for t in aarch64-apple-darwin x86_64-apple-darwin; do
    cargo build --release --target "$t"
  done
  lipo -create -output "$app/Contents/MacOS/fotokiste" target/*-apple-darwin/release/fotokiste
else
  cargo build --release
  cp target/release/fotokiste "$app/Contents/MacOS/"
fi
cp packaging/Info.plist "$app/Contents/"
cp assets/icon.icns "$app/Contents/Resources/"
codesign --force --sign - "$app"
echo "Done: $PWD/$app"
