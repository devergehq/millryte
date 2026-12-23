#!/usr/bin/env bash
# Check what scripts/bundle-mac.sh does with the tools' versions: scripts/check-bundle.sh <folder with the four tools>
# It signs with no certificate, writes only to a folder of its own, and never opens the app.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TOOLS="$(cd "$1" && pwd)" || exit 64
DIR="$(mktemp -d)"; trap 'rm -rf "$DIR"' EXIT
export SIGN_ID=-
BAD=0
that() { if "${@:2}"; then echo "ok    $1"; else echo "FAIL  $1"; BAD=1; fi; }
bundle() { rm -rf "$DIR/out"; mkdir "$DIR/out"; "$ROOT/scripts/bundle-mac.sh" --real "$DIR/tools" "$DIR/out" >"$DIR/said" 2>&1; }
fresh() { rm -rf "$DIR/tools"; cp -R "$TOOLS" "$DIR/tools"; }
refuses() { ! bundle && grep -q "$1" "$DIR/said" && [[ ! -d "$DIR/out/Millryte.app/Contents/_CodeSignature" ]]; }

fresh
that "a bundle with all four tools is made" bundle
T="$DIR/out/Millryte.app/Contents/Resources/millryte.json"
for i in 0 1 2 3; do
  P="$(plutil -extract "tools.$i.program" raw "$T")"
  WANT="$("$DIR/out/Millryte.app/Contents/$P" --version)"
  that "the table has the version of $(basename "$P")" \
    test "$(plutil -extract "tools.$i.version" raw "$T")" = "${WANT##* }"
done
that "the table is still JSON" plutil -convert json -o /dev/null "$T"
that "and is not a property list" grep -q '^ *{' "$T"
that "macOS lets the helper take this version back (no update policy of its own)" eval '! plutil -extract NSUpdateSecurityPolicy raw "$DIR/out/Millryte.app/Contents/Info.plist" >/dev/null 2>&1'
L="$DIR/out/Millryte.app/Contents/Helpers/launcher"
SAYS="$(codesign -dv "$L" 2>&1)"
that "the launcher has an identifier of its own" grep -q "^Identifier=au.com.deverge.millryte.launcher$" <<<"$SAYS"
SAYS="$(otool -L "$L"; strings "$L")"
that "and brings neither SQLite nor AppKit" eval '[[ "$SAYS" == *libSystem* ]] && ! grep -qi "sqlite\|AppKit" <<<"$SAYS"'
H="$DIR/out/Millryte.app/Contents/Helpers/millryte-helper"
SAYS="$(codesign -dv "$H" 2>&1)"
that "the helper has an identifier of its own" grep -q "^Identifier=au.com.deverge.millryte.helper$" <<<"$SAYS"
cp "$H" "$DIR/helper"
that "and is still signed when it is copied out of the app" codesign --verify --strict "$DIR/helper"
SAYS="$(otool -L "$H")"
that "and does without AppKit" eval '[[ "$SAYS" == *libSystem* && "$SAYS" != *AppKit* ]]'
that "nothing changed after the app was signed" codesign --verify --deep --strict "$DIR/out/Millryte.app"

rm "$DIR/tools/rulebook"
that "a missing tool stops it" refuses "no rulebook in"
fresh; printf '#!/bin/sh\nexit 3\n' > "$DIR/tools/floor"; chmod +x "$DIR/tools/floor"
that "a tool that does not say its version stops it" refuses "floor does not say its version"
fresh; printf '#!/bin/sh\necho hello\n' > "$DIR/tools/floor"; chmod +x "$DIR/tools/floor"
that "a tool that says something else stops it" refuses "floor says its version is: hello"
exit $BAD
