#!/usr/bin/env bash
# Have Apple check a finished release, and put its answer into the app. **This uploads the app to Apple.** A person runs it.
#
#   scripts/notarize.sh <Millryte.app> <name of the stored sign-in>
#   ASC_KEY_ID=<id> ASC_ISSUER_ID=<id> scripts/notarize.sh <Millryte.app> --key <the key's file>
#
# The sign-in is stored once, by the person whose it is, and never given to this script:
#   xcrun notarytool store-credentials <name> --team-id X5QKPRCC72
# --key is for GitHub, where nothing is stored: a team key of App Store Connect. See .github/workflows/release.yml.
set -euo pipefail
. "$(dirname "$0")/release-lib.sh"
[[ $# -ge 2 && -d "$1" ]] || fail "see the top of this file"
APP="$1"
if [[ "$2" == --key ]]; then
  [[ $# == 3 && -s "$3" && -n "${ASC_KEY_ID:-}" && -n "${ASC_ISSUER_ID:-}" ]] || fail "--key needs the file of the key, ASC_KEY_ID and ASC_ISSUER_ID"
  WHO=(--key "$3" --key-id "$ASC_KEY_ID" --issuer "$ASC_ISSUER_ID")
else
  [[ $# == 2 ]] || fail "see the top of this file"
  WHO=(--keychain-profile "$2")
fi
DIR="$(new_folder)"; trap 'rm -rf "$DIR"' EXIT
ditto -c -k --sequesterRsrc --keepParent "$APP" "$DIR/Millryte.zip"
echo "Sending it to Apple. The answer takes some minutes."
# How it ends does not say what Apple found: only the status in the answer does.
xcrun notarytool submit "$DIR/Millryte.zip" "${WHO[@]}" --wait --output-format json > "$DIR/said" || true
STATUS="$(field "$DIR/said" status || true)" ID="$(field "$DIR/said" id || true)"
[[ "$STATUS" == Accepted ]] || cat "$DIR/said" >&2
# The words that Apple has for it. Any other is not taken for an answer.
case "$STATUS" in
  Accepted) ;;
  Invalid | Rejected)
    [[ -z "$ID" ]] || xcrun notarytool log "$ID" "${WHO[@]}" >&2 || true
    fail "Apple did not accept it: $STATUS" ;;
  "In Progress") fail "Apple is not finished with it. Run this again later" ;;
  *) fail "there is no answer from Apple that this can read" ;;
esac
xcrun stapler staple "$APP" || fail "Apple accepted it, and its answer could not be put into the app. Run this again"
xcrun stapler validate "$APP" || fail "Apple's answer is not in the app"
spctl --assess --type execute "$APP" || fail "macOS would not open it"
echo "Apple has checked $APP"
