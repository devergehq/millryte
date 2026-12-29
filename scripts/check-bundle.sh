#!/usr/bin/env bash
# Check what scripts/bundle-mac.sh does with the tools' versions: scripts/check-bundle.sh <folder with the four tools>
# It signs with no certificate, writes only to a folder of its own, and never opens the app: that one only draws pictures.
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TOOLS="$(cd "$1" && pwd)" || exit 64
. "$ROOT/scripts/release-lib.sh"
DIR="$(new_folder)" || exit 1; trap 'rm -rf "${DIR:?}"' EXIT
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
# The exact text, in the program itself.
built_in() { perl -0777 -e 'local (@ARGV) = @ARGV; my ($t, $p) = map { open my $f, "<", $_ or die; <$f> } @ARGV; exit(index($p, $t) < 0)' "$T" "$1"; }
that "that table is built into the app" built_in "$DIR/out/Millryte.app/Contents/MacOS/Millryte"
that "and into the command" built_in "$DIR/out/Millryte.app/Contents/Helpers/millryte"
that "the list of tools for agents is in it" cmp -s "$ROOT/resources/agent-tools.txt" "$DIR/out/Millryte.app/Contents/Resources/agent-tools.txt"
that "and the list of commands for other Macs" cmp -s "$ROOT/resources/mac-commands.txt" "$DIR/out/Millryte.app/Contents/Resources/mac-commands.txt"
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
# The icon that Info.plist names.
icon() { echo "$1/Contents/Resources/$(plutil -extract CFBundleIconFile raw "$1/Contents/Info.plist").icns"; }
name() { plutil -extract CFBundleName raw "$1/Contents/Info.plist"; }
that "it is called Millryte" eval '[[ "$(name "$DIR/out/Millryte.app")" == Millryte ]]'
that "it has the icon" cmp -s "$(icon "$DIR/out/Millryte.app")" "$ROOT/resources/icon.icns"
for NAME in icon icon-test; do
  iconutil -c iconset -o "$DIR/$NAME.iconset" "$ROOT/resources/$NAME.icns"
  # Why not 16 and 32: see scripts/draw-icons.sh.
  that "$NAME.icns has the sizes from 128 up, and no smaller one" test "$(ls "$DIR/$NAME.iconset" | tr '\n' ' ')" = \
    "icon_128x128.png icon_128x128@2x.png icon_256x256.png icon_256x256@2x.png icon_512x512.png icon_512x512@2x.png "
done
sed 's/"au.com.deverge.millryte"/"test.millryte.icon"/' "$ROOT/resources/millryte.json" > "$DIR/test.json"
mkdir "$DIR/test"
that "a test copy is made" eval '"$ROOT/scripts/bundle-mac.sh" --test test.millryte.icon "$DIR/test.json" "$DIR/tools" "$DIR/test" >"$DIR/said" 2>&1'
that "and its icon says TEST" cmp -s "$(icon "$DIR/test/Millryte.app")" "$ROOT/resources/icon-test.icns"
that "and it is called Millryte TEST" eval '[[ "$(name "$DIR/test/Millryte.app")" == "Millryte TEST" ]]'
mkdir "$DIR/pictures"
SAYS="$("$DIR/test/Millryte.app/Contents/MacOS/Millryte" --draw-windows "$DIR/pictures")"
that "and its windows find the icon in the bundle" grep -q "^icon: yes$" <<<"$SAYS"
# The hooks for tests can shorten the updater's limits and replace launchctl.
hooks() { LC_ALL=C grep -aq "$1" "$DIR/out/Millryte.app/Contents/MacOS/Millryte"; }
that "a debug build has the hooks for tests, so the next check can fail" eval 'hooks MILLRYTE_TEST_FAST && hooks test-github && hooks test-click && hooks "the click in"'
that "the app for tests can be brought a sign-in link by hand, under this name" grep -q '"MILLRYTE_TEST_LINKS"' "$ROOT/src/bin/headless.rs"
that "and this one cannot" eval '! hooks MILLRYTE_TEST_LINKS'
updates() { test "$("$DIR/out/Millryte.app/Contents/MacOS/Millryte" --updates-itself)" = "$1"; }
that "an app never updates itself unless that was asked for" updates false
that "UPDATES=1 is refused: only --release makes one that updates itself" eval '! UPDATES=1 bundle && grep -q "UPDATES is no longer used" "$DIR/said"'
that "programs from a folder are never signed as a release" eval '! SIGN_ID="Developer ID Application" bundle && grep -q "is not signed as one" "$DIR/said"'
that "a release build of one's own is made" eval 'PROFILE=release bundle'
that "and does not update itself, whatever the environment says" eval 'MILLRYTE_UPDATES=1 PROFILE=release bundle && updates false'
that "and has no hooks for tests" eval '! hooks MILLRYTE_TEST && ! hooks test-github && ! hooks test-click && ! hooks "the click in"'

printf '#!/bin/sh\necho floor 98.7.6\n' > "$DIR/tools/floor"; chmod +x "$DIR/tools/floor"
that "a bundle with another version of a tool is made" bundle
that "and its table has that version" test "$(plutil -extract tools.2.version raw "$T")" = 98.7.6
that "and is built into the app in place of the last one" built_in "$DIR/out/Millryte.app/Contents/MacOS/Millryte"

rm "$DIR/tools/rulebook"
that "a missing tool stops it" refuses "no rulebook in"
fresh; printf '#!/bin/sh\nexit 3\n' > "$DIR/tools/floor"; chmod +x "$DIR/tools/floor"
that "a tool that does not say its version stops it" refuses "floor does not say its version"
fresh; printf '#!/bin/sh\necho hello\n' > "$DIR/tools/floor"; chmod +x "$DIR/tools/floor"
that "a tool that says something else stops it" refuses "floor says its version is: hello"
exit $BAD
