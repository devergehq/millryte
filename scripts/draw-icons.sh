#!/usr/bin/env bash
# Make resources/icon.icns and icon-test.icns from their drawings: scripts/draw-icons.sh
# Only after a drawing has changed. It needs `rsvg-convert` (brew install librsvg).
set -euo pipefail
. "$(dirname "$0")/release-lib.sh"
cd "$(dirname "$0")/../resources"
DIR="$(new_folder)"; trap 'rm -rf "${DIR:?}"' EXIT
for NAME in icon icon-test; do
  mkdir "$DIR/$NAME.iconset"
  # Not 16 and 32: macOS 26 takes a tile that small for a wrong shape, and puts it on a grey one. Without them it makes
  # them from the larger ones, and those are right.
  for SIZE in 128 256 512; do
    rsvg-convert -w "$SIZE" -h "$SIZE" -o "$DIR/$NAME.iconset/icon_${SIZE}x$SIZE.png" "$NAME.svg"
    rsvg-convert -w $((SIZE * 2)) -h $((SIZE * 2)) -o "$DIR/$NAME.iconset/icon_${SIZE}x$SIZE@2x.png" "$NAME.svg"
  done
  iconutil -c icns -o "$NAME.icns" "$DIR/$NAME.iconset"
done
