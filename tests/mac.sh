#!/bin/bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# Uses the real program: copies a photo, then drags one into another window.
set -u
mkdir -p shots
app=$PWD/Fotokiste.app
photo=$PWD/tests/photos/$(ls tests/photos | head -1)

"$app/Contents/MacOS/fotokiste" --copy "$photo" || exit 1
info=$(osascript -e 'clipboard info'); echo "clipboard: $info"
[[ $info == *"furl"* && $info == *TIFF* ]] || { echo "clipboard is incomplete"; exit 1; }

export FOTOKISTE_HOME=$(mktemp -d)
echo "{\"folders\":[\"$PWD/tests/photos\"],\"theme\":\"light\"}" > "$FOTOKISTE_HOME/settings.json"
"$app/Contents/MacOS/fotokiste" > shots/log.txt 2>&1 &
pid=$!
sleep 7
swiftc -o /tmp/dragtest tests/mac-drag.swift || exit 1
/tmp/dragtest $pid; result=$?
sleep 1
screencapture -x shots/after.png
kill -0 $pid || { echo "the program crashed"; cat shots/log.txt; exit 1; }
kill $pid
[ $result = 0 ] || { echo "drag test failed ($result)"; exit 1; }
