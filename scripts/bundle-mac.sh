#!/usr/bin/env bash
# Build Millryte and put Millryte.app together. Adapted from the scripts of Allele and Fini.
#
#   scripts/bundle-mac.sh --test <identifier> <table.json> <tools folder> <where to put it>
#   scripts/bundle-mac.sh --real <tools folder> <where to put it>
#
# --test makes a copy that shares nothing with the real app: its own identifier, ports and folder, from the table.
# --real must be asked for, because opening that bundle makes macOS run it at every login.
#
# SIGN_ID is the signing identity. The default is "Developer ID Application"; "-" is no certificate, for a build
# without the key. PROFILE=release makes a release build.
#
#   Contents/MacOS/Millryte                             the app
#   Contents/Helpers/millryte                           the command. Not in MacOS/, where it would be the same file
#   Contents/Helpers/<tool>                             each tool of the table that is in the tools folder
#   Contents/Library/LaunchAgents/<identifier>.plist    how macOS runs the app
#   Contents/Resources/millryte.json                    the table of tools
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
REAL=au.com.deverge.millryte
fail() { echo "bundle: $*" >&2; exit 64; }

case "${1:-}" in
  --test) [[ $# == 5 ]] || fail "see the top of this file"
          ID="$2" TABLE="$3" TOOLS="$4" OUT="$5"
          [[ "$ID" != "$REAL" ]] || fail "a test must not use the real identifier" ;;
  --real) [[ $# == 3 ]] || fail "see the top of this file"
          ID="$REAL" TABLE="$ROOT/resources/millryte.json" TOOLS="$2" OUT="$3" ;;
  *) fail "see the top of this file" ;;
esac
[[ "$ID" =~ ^[A-Za-z0-9.-]+$ ]] || fail "not an identifier: $ID"
[[ "$(plutil -extract identifier raw "$TABLE")" == "$ID" ]] || fail "$TABLE is for another identifier"

PROFILE="${PROFILE:-debug}"; FLAG=()
[[ "$PROFILE" == release ]] && FLAG=(--release)
cargo build --manifest-path "$ROOT/Cargo.toml" ${FLAG[@]+"${FLAG[@]}"} --bin millryte-app --bin millryte
BIN="${CARGO_TARGET_DIR:-$ROOT/target}/$PROFILE"

APP="$OUT/Millryte.app"; C="$APP/Contents"
rm -rf "$APP"
mkdir -p "$C/MacOS" "$C/Helpers" "$C/Resources" "$C/Library/LaunchAgents"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)"
BUILD="$(git -C "$ROOT" rev-list --count HEAD)"
sed -e "s/IDENTIFIER/$ID/; s/VERSION/$VERSION/; s/>BUILD</>$BUILD</" "$ROOT/resources/Info.plist" > "$C/Info.plist"
sed -e "s/IDENTIFIER/$ID/g" "$ROOT/resources/agent.plist" > "$C/Library/LaunchAgents/$ID.plist"
plutil -lint -s "$C/Info.plist" "$C/Library/LaunchAgents/$ID.plist"
cp "$TABLE" "$C/Resources/millryte.json"
cp "$BIN/millryte-app" "$C/MacOS/Millryte"
cp "$BIN/millryte" "$C/Helpers/millryte"

# Inside out, never --deep. The hardened runtime with no exceptions: otherwise another program could run inside
# the app and be given a sign-in link. Every program has an identifier of its own, and only the app has the app's.
SIGN=(codesign --force --options runtime --sign "${SIGN_ID:-Developer ID Application}")
if [[ "$PROFILE" == release && "${SIGN_ID:-}" != "-" ]]; then SIGN+=(--timestamp); else SIGN+=(--timestamp=none); fi
"${SIGN[@]}" --identifier "$ID.command" "$C/Helpers/millryte"
N="$(plutil -extract tools raw "$TABLE")"
for ((i = 0; i < N; i++)); do
  P="$(plutil -extract "tools.$i.program" raw "$TABLE")"
  if [[ -f "$TOOLS/$(basename "$P")" ]]; then
    cp "$TOOLS/$(basename "$P")" "$C/$P"
    "${SIGN[@]}" --identifier "$ID.tool.$(plutil -extract "tools.$i.name" raw "$TABLE")" "$C/$P"
  else
    echo "bundle: no $(basename "$P") in $TOOLS; the menu will say that it is missing" >&2
  fi
done
"${SIGN[@]}" "$APP"
codesign --verify --deep --strict "$APP"
echo "$APP"
