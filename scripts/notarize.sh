#!/usr/bin/env bash
# Have Apple check a finished release, and put its answer into the app. **This uploads the app to Apple.** A person runs it.
#
#   scripts/notarize.sh <Millryte.app> <name of the stored sign-in>
#
# The sign-in is stored once, by the person whose it is, and never given to this script:
#   xcrun notarytool store-credentials <name> --team-id X5QKPRCC72
set -euo pipefail
. "$(dirname "$0")/release-lib.sh"
[[ $# == 2 && -d "$1" ]] || fail "see the top of this file"
APP="$1" WHO="$2"
DIR="$(new_folder)"; trap 'rm -rf "$DIR"' EXIT
ditto -c -k --sequesterRsrc --keepParent "$APP" "$DIR/Millryte.zip"
echo "Sending it to Apple. The answer takes some minutes."
# How it ends does not say what Apple found: only the status in the answer does.
xcrun notarytool submit "$DIR/Millryte.zip" --keychain-profile "$WHO" --wait --output-format json > "$DIR/said" || true
STATUS="$(field "$DIR/said" status || true)" ID="$(field "$DIR/said" id || true)"
if [[ "$STATUS" != Accepted ]]; then
  cat "$DIR/said" >&2
  [[ -z "$ID" ]] || xcrun notarytool log "$ID" --keychain-profile "$WHO" >&2 || true
  fail "Apple did not accept it: ${STATUS:-no answer}"
fi
xcrun stapler staple "$APP" || fail "Apple accepted it, and its answer could not be put into the app. Run this again"
xcrun stapler validate "$APP" || fail "Apple's answer is not in the app"
spctl --assess --type execute "$APP" || fail "macOS would not open it"
echo "Apple has checked $APP"
