#!/usr/bin/env bash
# Sign every program in Millryte.app, and then the app. scripts/bundle-mac.sh does this at its end. By itself it is for an app that was
# built without the certificate (SIGN_ID=-) and gets its real signature elsewhere, as on GitHub.
#
#   SIGN_ID=<identity> scripts/sign-mac.sh <Millryte.app> [--timestamp]
#
# --timestamp asks Apple for the time, which a release needs. Without a certificate there is none.
set -euo pipefail
. "$(dirname "$0")/release-lib.sh"
[[ -d "${1:-}" && ( $# == 1 || ( $# == 2 && "$2" == --timestamp ) ) ]] || fail "see the top of this file"
C="$1/Contents" WHO="${SIGN_ID:-Developer ID Application}" STAMP=--timestamp=none
[[ $# == 1 || "$WHO" == - ]] || STAMP=--timestamp
ID="$(field "$C/Info.plist" CFBundleIdentifier)" && N="$(field "$C/Resources/millryte.json" tools)" || fail "$1 is not a whole app"

# Inside out, never --deep. The hardened runtime with no exceptions: otherwise another program could run inside
# the app and be given a sign-in link. Every program has an identifier of its own, and only the app has the app's.
SIGN=(codesign --force --options runtime --sign "$WHO" "$STAMP")
for ((i = 0; i < N; i++)); do
  P="$(field "$C/Resources/millryte.json" "tools.$i.program")" && NAME="$(field "$C/Resources/millryte.json" "tools.$i.name")" \
    || fail "tool $i needs a program and a name"
  "${SIGN[@]}" --identifier "$ID.tool.$NAME" "$C/$P"
done
"${SIGN[@]}" --identifier "$ID.command" "$C/Helpers/millryte"
"${SIGN[@]}" --identifier "$ID.launcher" "$C/Helpers/launcher"
"${SIGN[@]}" --identifier "$ID.helper" "$C/Helpers/millryte-helper"
"${SIGN[@]}" "$1"
codesign --verify --deep --strict "$1"
